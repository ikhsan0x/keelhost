#!/bin/sh
# Stands in for nft, sshd and systemctl in the firewall tests. A test links
# to it under one of those names; its files live next to the link.
#
#   table        the nftables script that is "in the kernel" (nft)
#   nft-refuses  if present, nft -f fails with this text
#   sshd-T       what `sshd -T` prints; without it sshd fails
#   ssh-socket   what `systemctl show ssh.socket` prints; without it it fails
dir=$(dirname "$0")
case "$(basename "$0"):$*" in
"nft:-f -")
	script=$(cat)
	if [ -e "$dir/nft-refuses" ]; then
		cat "$dir/nft-refuses" >&2
		exit 1
	fi
	printf '%s\n' "$script" >>"$dir/nft-log"
	case $script in
	*"table inet keelhost {"*)
		printf '%s\n' "$script" >"$dir/table.new" && mv "$dir/table.new" "$dir/table"
		;;
	*) rm -f "$dir/table" ;;
	esac
	;;
"nft:-t list table inet keelhost") exec cat "$dir/table" 2>/dev/null ;;
"sshd:-T") exec cat "$dir/sshd-T" ;;
"systemctl:show ssh.socket "*) exec cat "$dir/ssh-socket" ;;
*)
	echo "unexpected call: $0 $*" >&2
	exit 64
	;;
esac
