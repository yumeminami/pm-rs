#!/usr/bin/env bash
set -euo pipefail
bundle_root=/private/tmp/pm-rs-linux-226483e
unit_name=pm-rs-native-226483e
archive_hash=0682b72a8094aa6e4e164a86ad8962a3337a13f3ddd54182fca38557c7dd59c9
printf '%s  %s\n' "$archive_hash" "$bundle_root/bundle.tar.gz" | nice -n 15 sha256sum -c -
umask 077
nice -n 15 tar --keep-old-files --no-same-owner --no-same-permissions -xzf "$bundle_root/bundle.tar.gz" -C "$bundle_root"
test "$(systemctl show "$unit_name.service" -p LoadState --value)" = not-found
sudo -n systemd-run --no-ask-password --unit="$unit_name" --service-type=exec --remain-after-exit \
  --uid=ubuntu --gid=ubuntu --working-directory="$bundle_root/source" \
  --property=CPUQuota=100% --property=CPUWeight=10 --property=MemoryMax=512M \
  --property=MemorySwapMax=0 --property=TasksMax=256 --property=RuntimeMaxSec=3600 \
  --property=TimeoutStopSec=10 --property=KillMode=control-group --property=Restart=no \
  --property=Nice=15 --property=IOWeight=10 --property=OOMPolicy=kill \
  --property=PrivateNetwork=yes --property=PrivateTmp=yes --property=PrivateDevices=yes \
  --property=ProtectSystem=strict --property=ProtectHome=yes --property=NoNewPrivileges=yes \
  --property=ProtectKernelTunables=yes --property=ProtectControlGroups=yes \
  --property=CapabilityBoundingSet= \
  --property="ReadWritePaths=$bundle_root/reports" \
  --property="BindReadOnlyPaths=$bundle_root:/tmp/pm-rs-linux-226483e" \
  --property="StandardOutput=append:$bundle_root/reports/service.stdout" \
  --property="StandardError=append:$bundle_root/reports/service.stderr" \
  --setenv=PATH=/usr/bin:/bin --setenv=PYTHONDONTWRITEBYTECODE=1 --setenv=LC_ALL=C.UTF-8 \
  /usr/bin/python3 "$bundle_root/source/scripts/linux_acceptance.py" \
  --bundle "$bundle_root" --output "$bundle_root/reports/run01"
systemctl show "$unit_name.service" -p Id -p ActiveState -p SubState -p MainPID -p ExecMainStatus \
  -p CPUQuotaPerSecUSec -p MemoryMax -p MemorySwapMax -p TasksMax -p PrivateNetwork -p PrivateTmp \
  -p ReadWritePaths -p BindReadOnlyPaths > "$bundle_root/reports/unit-initial.txt"
