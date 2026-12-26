#!/bin/sh
# Stands in for nft, sshd, systemctl and journalctl in the firewall tests. A test links
# to it under one of those names; its files live next to the link.
#
#   table        the nftables script that is "in the kernel" (nft)
#   nft-refuses  if present, nft -f fails with this text
#   sshd-T       what `sshd -T` prints; without it sshd fails
#   ssh-rules    the script with the rules of the SSH guard (nft)
#   ssh-blocked  its blocked addresses, one "ADDRESS SECONDS" per line (nft)
#   journal      sshd's messages, followed as they are added (journalctl)
#   accepted     its messages of the last month about logins that worked
#   ssh-socket   what `systemctl show ssh.socket` prints; without it it fails
dir=$(dirname "$0")
case "$(basename "$0"):$*" in
"nft:-f -")
	script=$(cat)
	if [ -e "$dir/nft-refuses" ]; then
		cat "$dir/nft-refuses" >&2
		exit 1
	fi
	case $script in
	*"inet keelhost_ssh"*)
		printf '%s\n' "$script" >>"$dir/ssh-log"
		touch "$dir/ssh-blocked"
		# The last line decides: "add element ... { A timeout 3600s }" or
		# "delete element ... { A }", after a line that removes A.
		last=$(printf '%s\n' "$script" | grep -v '^$' | tail -n 1)
		address=$(printf '%s\n' "$last" | sed -n 's/.*{ \([0-9a-f:.]*\) .*/\1/p')
		case $last in
		"delete table"*) rm -f "$dir/ssh-rules" "$dir/ssh-blocked" ;;
		*" element "*)
			grep -v "^$address " "$dir/ssh-blocked" >"$dir/ssh-blocked.new"
			printf '%s\n' "$last" | sed -n 's/.*{ \(.*\) timeout \([0-9]*\)s }/\1 \2/p' \
				>>"$dir/ssh-blocked.new"
			mv "$dir/ssh-blocked.new" "$dir/ssh-blocked"
			;;
		*) printf '%s\n' "$script" >"$dir/ssh-rules" ;;
		esac
		exit 0
		;;
	esac
	printf '%s\n' "$script" >>"$dir/nft-log"
	case $script in
	*"table inet keelhost {"*)
		printf '%s\n' "$script" >"$dir/table.new" && mv "$dir/table.new" "$dir/table"
		;;
	*) rm -f "$dir/table" ;;
	esac
	;;
"nft:-t list table inet keelhost") exec cat "$dir/table" 2>/dev/null ;;
"nft:-j list table inet keelhost_ssh")
	mark=$(sed -n 's/.*comment "\(.*\)".*/\1/p' "$dir/ssh-rules" 2>/dev/null) || exit 1
	[ -n "$mark" ] || exit 1
	elements=$(sed 's/\(.*\) \(.*\)/{"elem":{"val":"\1","timeout":\2,"expires":\2}}/' "$dir/ssh-blocked" |
		paste -sd, -)
	printf '{"nftables":[{"set":{"elem":[%s]}},{"rule":{"comment":"%s"}}]}\n' "$elements" "$mark"
	;;
"journalctl:"*" --follow "*) exec tail -n +1 -f "$dir/journal" ;;
"journalctl:"*" --grep=^Accepted "*) exec cat "$dir/accepted" ;;
"sshd:-T") exec cat "$dir/sshd-T" ;;
"systemctl:show ssh.socket "*) exec cat "$dir/ssh-socket" ;;
*)
	echo "unexpected call: $0 $*" >&2
	exit 64
	;;
esac
