#!/usr/bin/env bash
# Blue/green switch for the storefront.
set -euo pipefail

readonly LIVE_LINK=/srv/storefront/current
readonly CANDIDATE="/srv/storefront/releases/$1"

health_of() {
  curl --silent --fail --max-time 3 "http://127.0.0.1:$1/healthz" >/dev/null
}

systemctl start "storefront@$1.service"
for attempt in {1..20}; do
  health_of 9090 && break
  [[ $attempt -eq 20 ]] && { echo "candidate never became healthy" >&2; exit 70; }
  sleep 1
done

previous=$(readlink -f "$LIVE_LINK")
ln -sfn "$CANDIDATE" "$LIVE_LINK"
systemctl reload caddy
echo "switched from ${previous##*/} to $1; roll back with: ln -sfn $previous $LIVE_LINK"
