#!/usr/bin/env bash
# Small Vultr API client for the real-server test (docs/runbooks/e2e-vultr.md).
#
#   vultr.sh create  OS_ID REGION PLAN LABEL RUN_TAG PUBKEY_FILE  -> prints the instance id
#   vultr.sh wait    ID       -> waits until active, prints "IPV4 IPV6"
#   vultr.sh delete  ID       -> deletes it and waits until the API no longer knows it
#   vultr.sh destroy-tag TAG  -> deletes every instance with this tag
#   vultr.sh sweep   HOURS    -> deletes e2e instances older than HOURS (safety net)
#   vultr.sh count   TAG      -> prints how many instances carry this tag
#
# The API key comes from VULTR_API_KEY. It is passed to curl on stdin, so it
# never shows in the process list, and this script never prints it.
set -euo pipefail

API=https://api.vultr.com/v2
# Every instance this test creates carries this tag; sweep only touches these.
E2E_TAG=keelhost-e2e

die() {
	printf 'error: %s\n' "$*" >&2
	exit 1
}

[[ -n ${VULTR_API_KEY:-} ]] || die "VULTR_API_KEY is empty: add it under Settings > Secrets and variables > Actions"

# api METHOD PATH [JSON]: prints the body; fails on HTTP >= 400 (body on stderr).
api() {
	local method=$1 path=$2 body=${3:-} out code
	out=$(mktemp)
	local args=(-sS -X "$method" -o "$out" -w '%{http_code}' --retry 3 --retry-all-errors
		--max-time 60 -H 'Content-Type: application/json' -K -)
	[[ -n $body ]] && args+=(--data-binary "$body")
	code=$(printf 'header = "Authorization: Bearer %s"\n' "$VULTR_API_KEY" | curl "${args[@]}" "$API$path") || {
		rm -f "$out"
		die "$method $path: request failed"
	}
	if ((code >= 400)); then
		printf '%s %s: HTTP %s: %s\n' "$method" "$path" "$code" "$(head -c 500 "$out")" >&2
		rm -f "$out"
		return 1
	fi
	cat "$out"
	rm -f "$out"
}

# status ID: prints the HTTP status of GET /instances/ID (404 once deleted).
status() {
	printf 'header = "Authorization: Bearer %s"\n' "$VULTR_API_KEY" |
		curl -sS -o /dev/null -w '%{http_code}' --max-time 30 -K - "$API/instances/$1"
}

create() {
	local os_id=$1 region=$2 plan=$3 label=$4 run_tag=$5 pubkey_file=$6 pubkey user_data body
	pubkey=$(<"$pubkey_file")
	# Only the test's own key may log in as root. Password logins stay as the
	# image ships them, so the SSH hardening check sees a real default.
	user_data=$(
		base64 -w0 <<-EOF
			#cloud-config
			runcmd:
			  - install -d -m 700 /root/.ssh
			  - echo '$pubkey' >> /root/.ssh/authorized_keys
			  - chmod 600 /root/.ssh/authorized_keys
		EOF
	)
	body=$(jq -cn --argjson os "$os_id" --arg region "$region" --arg plan "$plan" \
		--arg label "$label" --arg tag "$E2E_TAG" --arg run "$run_tag" --arg ud "$user_data" \
		'{region: $region, plan: $plan, os_id: $os, label: $label, hostname: $label,
		  tags: [$tag, $run], enable_ipv6: true, backups: "disabled",
		  activation_email: false, user_data: $ud}')
	api POST /instances "$body" | jq -r '.instance.id'
}

wait_active() {
	local id=$1 i info st srv ip ip6
	for i in $(seq 1 90); do
		info=$(api GET "/instances/$id")
		st=$(jq -r '.instance.status' <<<"$info")
		srv=$(jq -r '.instance.server_status' <<<"$info")
		ip=$(jq -r '.instance.main_ip' <<<"$info")
		ip6=$(jq -r '.instance.v6_main_ip // ""' <<<"$info")
		if [[ $st == active && $ip != 0.0.0.0 && -n $ip ]]; then
			printf '%s %s\n' "$ip" "${ip6:--}"
			return 0
		fi
		printf 'waiting for %s: status=%s server_status=%s (%s)\n' "$id" "$st" "$srv" "$i" >&2
		sleep 10
	done
	die "instance $id did not become active in 15 minutes"
}

delete() {
	local id=$1 i code
	[[ $id =~ ^[0-9a-f-]{36}$ ]] || die "not an instance id: $id"
	api DELETE "/instances/$id" >/dev/null || true
	for i in $(seq 1 30); do
		code=$(status "$id")
		if [[ $code == 404 ]]; then
			echo "deleted $id"
			return 0
		fi
		# A delete sent while the instance was still being set up can be
		# ignored, so it is sent again.
		if ((i % 5 == 0)); then
			api DELETE "/instances/$id" >/dev/null || true
		fi
		sleep 10
	done
	die "instance $id still exists after 5 minutes (HTTP $code)"
}

list_tag() {
	api GET "/instances?tag=$1&per_page=100" | jq -c '.instances[]'
}

destroy_tag() {
	local tag=$1 id
	[[ $tag == "$E2E_TAG"* || $tag == run-* ]] || die "refusing to delete by tag $tag"
	for id in $(list_tag "$tag" | jq -r '.id'); do
		delete "$id"
	done
}

sweep() {
	local hours=$1 now id created
	now=$(date -u +%s)
	while IFS=$'\t' read -r id created; do
		[[ -n $id ]] || continue
		if (($(date -u -d "$created" +%s) < now - hours * 3600)); then
			echo "deleting leftover e2e instance $id (created $created)"
			delete "$id"
		fi
	done < <(list_tag "$E2E_TAG" | jq -r '[.id, .date_created] | @tsv')
}

count() {
	list_tag "$1" | grep -c . || true
}

cmd=${1:-}
shift || true
case $cmd in
create) create "$@" ;;
wait) wait_active "$@" ;;
delete) delete "$@" ;;
destroy-tag) destroy_tag "$@" ;;
sweep) sweep "${1:-2}" ;;
count) count "$@" ;;
*) die "usage: see the top of $0" ;;
esac
