#!/usr/bin/env bash
set -euo pipefail
bundle_root=/private/tmp/pm-rs-linux-226483e
unit_name=pm-rs-torn-full-226483e
test "$(systemctl show "$unit_name.service" -p LoadState --value)" = not-found
sudo -n systemd-run --no-ask-password --unit="$unit_name" --service-type=exec --remain-after-exit \
  --uid=ubuntu --gid=ubuntu --working-directory="$bundle_root/source" \
  --property=CPUQuota=100% --property=CPUWeight=10 --property=MemoryMax=512M \
  --property=MemorySwapMax=0 --property=TasksMax=256 --property=RuntimeMaxSec=1800 \
  --property=TimeoutStopSec=10 --property=KillMode=control-group --property=Restart=no \
  --property=Nice=15 --property=IOWeight=10 --property=OOMPolicy=kill --property=IOAccounting=yes \
  --property="IOWriteBandwidthMax=/dev/nvme0n1 16M" --property="IOReadBandwidthMax=/dev/nvme0n1 32M" \
  --property=PrivateNetwork=yes --property=PrivateTmp=yes --property=PrivateDevices=yes \
  --property=ProtectSystem=strict --property=ProtectHome=yes --property=NoNewPrivileges=yes \
  --property=ProtectKernelTunables=yes --property=ProtectControlGroups=yes \
  --property=CapabilityBoundingSet= \
  --property="ReadWritePaths=$bundle_root/reports" \
  --property="BindReadOnlyPaths=$bundle_root:/tmp/pm-rs-linux-226483e" \
  --property="StandardOutput=append:$bundle_root/reports/matrix-service.stdout" \
  --property="StandardError=append:$bundle_root/reports/matrix-service.stderr" \
  --setenv=PATH=/usr/bin:/bin --setenv=PYTHONDONTWRITEBYTECODE=1 --setenv=LC_ALL=C.UTF-8 \
  /usr/bin/python3 "$bundle_root/reports/run-full-matrix.py"
systemctl show "$unit_name.service" -p Id -p ActiveState -p SubState -p MainPID -p ExecMainStatus \
  -p CPUQuotaPerSecUSec -p MemoryMax -p MemorySwapMax -p TasksMax -p PrivateNetwork -p PrivateTmp \
  -p ReadWritePaths -p BindReadOnlyPaths > "$bundle_root/reports/matrix-unit-initial.txt"
