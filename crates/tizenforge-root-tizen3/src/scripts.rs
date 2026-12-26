//! Generated Tizen 3 root chain scripts and unit file.

use crate::{Config, ROOT_SERVICE_SOCKET};
use tizenforge_root_reconcile::{DONE_MARKER, EXPECTED_MARKER};

/// The MIT notice that the generated scripts keep in their header.
pub const TIZEN3_ROOT_NOTICE: &str = "Adapted from tizen3-root (https://github.com/HFedorovskyi/tizen3-root), MIT License, Copyright (c) 2026 HFedorovskyi.";

/// The generated files of the Tizen 3 root chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scripts {
    /// The watchdog script `$BASE/rootinject.sh`.
    pub rootinject_sh: String,
    /// The root job runner `$BASE/rootd.sh`.
    pub rootd_sh: String,
    /// The systemd `--user` unit `rootinject.service`.
    pub rootinject_service: String,
    /// The boot hook `$BASE/hooks/50-tizenforge.sh`.
    pub hook: String,
}

impl Scripts {
    /// Generates all scripts from `config`.
    pub fn from_config(config: &Config) -> Scripts {
        Scripts {
            rootinject_sh: rootinject_script(&config.base),
            rootd_sh: rootd_script(&config.base),
            rootinject_service: rootinject_unit(&config.base),
            hook: tizenforge_hook(&config.base, &config.asset_dir),
        }
    }
}

const ROOTINJECT_TEMPLATE: &str = r##"#!/bin/sh
# @NOTICE@
# root re-injection watchdog. runs as owner (uid 5001) under systemd --user forever.
# rootd stamps $BASE/rootd.beat with unix time every 10s. /proc liveness is not
# readable from the User context (Smack), so the heartbeat is the only liveness signal.
BASE=@BASE@
LOG=$BASE/rootinject.log
HB=$BASE/rootd.beat

echo "watchdog start pid=$$" >> "$LOG"
[ -e "$HB" ] || { echo 0 > "$HB"; chsmack -a User "$HB" 2>/dev/null; }
echo $$ > "$BASE/rootinject.pid"

# the only call that still spawns uid 0: jpmsd's ExecuteUserShell from the "User"
# context (this watchdog). From the appcmd shell the same call is a no-op.
inject() {
  C=$(printf "\072")
  busctl call com.jackpack.migration /com/jackpack/migration com.jackpack.migration ExecuteUserShell s "0${C}/bin/sh < $BASE/rootd.sh >/dev/null 2>&1 &" >/dev/null 2>&1
  i=0
  while [ $i -lt 15 ]; do
    v=$(cat "$HB" 2>/dev/null)
    now=$(date +%s)
    if [ -n "$v" ] && [ $((now - v)) -lt 12 ]; then return 0; fi
    sleep 1
    i=$((i + 1))
  done
  return 1
}

alive() {
  v=$(cat "$HB" 2>/dev/null)
  [ -n "$v" ] || return 1
  [ $(( $(date +%s) - v )) -lt 30 ]
}

while true; do
  if ! alive; then
    if [ ! -e /tmp/rootd.pid ]; then
      # /tmp is tmpfs: no pid file means the first watchdog run after boot
      if inject; then echo "inject boot" >> "$LOG"; else echo "inject boot failed" >> "$LOG"; fi
    else
      # a stale beat right after resume is expected: rootd was frozen too and needs
      # one beat period to stamp again. injecting in that window is what used to
      # break wake-up from standby.
      sleep 12
      if ! alive; then
        if inject; then echo "inject" >> "$LOG"; else echo "inject failed" >> "$LOG"; fi
      fi
    fi
  fi
  sleep 10
done
"##;

const ROOTD_TEMPLATE: &str = r##"#!/bin/sh
# @NOTICE@
# root job runner. started as uid 0 by the boot watchdog.
# jobs: script pushed to /tmp/root.cmd whose last line is "#END"; output: /tmp/root.out.
# boot hooks: every */sh under $BASE/hooks runs in the background on start.
BASE=@BASE@
OUT=/tmp/root.out
CMD=/tmp/root.cmd
JOB=/tmp/root.job
HB=$BASE/rootd.beat

if [ -e /tmp/rootd.pid ]; then
  op=$(cat /tmp/rootd.pid 2>/dev/null)
  if [ -n "$op" ] && kill -0 "$op" 2>/dev/null; then exit 0; fi
fi
echo $$ > /tmp/rootd.pid
# the owner watchdog cannot stat a System-labelled file, so this one carries User
chsmack -a User /tmp/rootd.pid 2>/dev/null

# hooks go in through stdin: on this firmware `sh /opt/.../script` (path under
# $BASE as an argument) hangs the shell in a kernel wait, while `sh < script` works
if [ -d "$BASE/hooks" ]; then
  ( for h in "$BASE"/hooks/*.sh; do [ -f "$h" ] && sh < "$h"; done ) >> /tmp/hooks.log 2>&1 &
fi

echo "=== rootd up pid=$$ ===" >> "$OUT"
n=0
while true; do
  if [ -s "$CMD" ] && [ "$(tail -1 "$CMD" 2>/dev/null)" = "#END" ]; then
    mv "$CMD" "$JOB" 2>/dev/null
    echo "=== job ===" >> "$OUT"
    ( /bin/sh < "$JOB" >> "$OUT" 2>&1; echo "__rc=$?" >> "$OUT" ) &
  fi
  n=$((n + 1))
  if [ $((n % 10)) -eq 0 ]; then
    date +%s > "$HB"
    chsmack -a User "$HB" 2>/dev/null
  fi
  sleep 1
done
"##;

const UNIT_TEMPLATE: &str = r##"[Unit]
Description=TizenForge root inject watchdog

[Service]
Type=simple
ExecStart=/bin/sh -c "sh < @BASE@/rootinject.sh"
Restart=always
RestartSec=5
StartLimitIntervalSec=0

[Install]
WantedBy=default.target
"##;

const HOOK_TEMPLATE: &str = r##"#!/bin/sh
# TizenForge Root boot hook for Tizen 3.
# @NOTICE@
# rootd runs this hook through stdin as uid 0: sh < $BASE/hooks/@HOOK_NAME@
BASE=@BASE@
ASSET_DIR=@ASSET_DIR@

# Tell TizenForge Startup that a boot reconcile pass is expected, and remove a stale done marker.
mkdir -p /run
printf 'version 1\n' > @EXPECTED@
rm -f @DONE@

# UEP accepts unsigned code only from a read-only vdfs file mount. A directory
# bind does not exempt its files. Tizen 3 has a shared mount namespace, so two
# mount commands per file are enough.
if [ -d "$ASSET_DIR" ]; then
  for asset in "$ASSET_DIR"/*; do
    [ -f "$asset" ] || continue
    mount --bind "$asset" "$asset" 2>/dev/null
    mount -o remount,ro,bind "$asset" 2>/dev/null
  done
fi

# A shared-object-only host build can set TIZENFORGE_TFHOST or add $ASSET_DIR/run-tfhost.
start_root_service() {
  if [ -n "$TIZENFORGE_TFHOST" ]; then
    $TIZENFORGE_TFHOST --library $ASSET_DIR/libtizenforge_root_service.so --base-dir $ASSET_DIR --data-dir $BASE/tizenforge-root-data -- @SOCKET@
  elif [ -x "$ASSET_DIR/run-tfhost" ]; then
    $ASSET_DIR/run-tfhost --library $ASSET_DIR/libtizenforge_root_service.so --base-dir $ASSET_DIR --data-dir $BASE/tizenforge-root-data -- @SOCKET@
  else
    $ASSET_DIR/tfhost --library $ASSET_DIR/libtizenforge_root_service.so --base-dir $ASSET_DIR --data-dir $BASE/tizenforge-root-data -- @SOCKET@
  fi
}

if [ -d "$ASSET_DIR" ]; then
  ( while true; do start_root_service; sleep 2; done ) &
fi
"##;

/// Generates `rootinject.sh` with `base`.
pub fn rootinject_script(base: &str) -> String {
    ROOTINJECT_TEMPLATE
        .replace("@NOTICE@", TIZEN3_ROOT_NOTICE)
        .replace("@BASE@", base)
}

/// Generates `rootd.sh` with `base`.
pub fn rootd_script(base: &str) -> String {
    ROOTD_TEMPLATE
        .replace("@NOTICE@", TIZEN3_ROOT_NOTICE)
        .replace("@BASE@", base)
}

/// Generates `rootinject.service` with `base`.
pub fn rootinject_unit(base: &str) -> String {
    UNIT_TEMPLATE.replace("@BASE@", base)
}

/// Generates the TizenForge boot hook with `base` and `asset_dir`.
pub fn tizenforge_hook(base: &str, asset_dir: &str) -> String {
    HOOK_TEMPLATE
        .replace("@NOTICE@", TIZEN3_ROOT_NOTICE)
        .replace("@BASE@", base)
        .replace("@ASSET_DIR@", asset_dir)
        .replace("@EXPECTED@", EXPECTED_MARKER)
        .replace("@DONE@", DONE_MARKER)
        .replace("@SOCKET@", ROOT_SERVICE_SOCKET)
        .replace("@HOOK_NAME@", crate::DEFAULT_HOOK_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DEFAULT_ASSET_DIR, DEFAULT_BASE, DEFAULT_HOOK_NAME};

    fn assert_posix(name: &str, script: &str) {
        assert!(
            script.starts_with("#!/bin/sh\n"),
            "{name} must start with the sh shebang"
        );
        assert!(!script.contains("#!/bin/bash"), "{name} uses bash");
        for (number, line) in script.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                continue;
            }
            let where_at = format!("{name}:{}", number + 1);
            assert!(!line.contains("[["), "{where_at} has [[");
            assert!(!line.contains("]]"), "{where_at} has ]]");
            assert!(
                !line.contains("function "),
                "{where_at} has a function keyword"
            );
            assert!(!line.contains(" == "), "{where_at} has ==");
            assert!(!line.contains("local "), "{where_at} has local");
            assert!(!line.contains("echo -e"), "{where_at} has echo -e");
            assert!(!line.contains("source "), "{where_at} has source");
        }
    }

    #[test]
    fn rootinject_service_has_the_required_lines_and_base() {
        let unit = rootinject_unit(DEFAULT_BASE);
        assert!(unit.contains("ExecStart=/bin/sh -c \"sh < /opt/usr/home/owner/rootinject.sh\""));
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("RestartSec=5"));
        assert!(unit.contains("StartLimitIntervalSec=0"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(!unit.contains("@BASE@"));
        let custom = rootinject_unit("/data/base");
        assert!(custom.contains("ExecStart=/bin/sh -c \"sh < /data/base/rootinject.sh\""));
    }

    #[test]
    fn rootinject_script_watches_the_heartbeat_and_injects() {
        let script = rootinject_script(DEFAULT_BASE);
        assert_posix("rootinject.sh", &script);
        assert!(script.contains("BASE=/opt/usr/home/owner"));
        assert!(script.contains("HB=$BASE/rootd.beat"));
        assert!(script.contains("chsmack -a User"));
        assert!(script.contains("printf \"\\072\""));
        assert!(script.contains(
            "busctl call com.jackpack.migration /com/jackpack/migration com.jackpack.migration ExecuteUserShell s \"0${C}/bin/sh < $BASE/rootd.sh >/dev/null 2>&1 &\""
        ));
        assert!(script.contains("sleep 12"));
        assert!(script.contains("-lt 12"));
        assert!(script.contains("rootinject.pid"));
        assert!(script.contains("rootinject.log"));
        assert!(script.contains("HFedorovskyi"));
        assert!(
            !script
                .lines()
                .any(|line| !line.trim_start().starts_with('#') && line.contains("/proc"))
        );
    }

    #[test]
    fn rootd_script_runs_jobs_and_hooks() {
        let script = rootd_script(DEFAULT_BASE);
        assert_posix("rootd.sh", &script);
        assert!(script.contains("BASE=/opt/usr/home/owner"));
        assert!(script.contains(
            "( for h in \"$BASE\"/hooks/*.sh; do [ -f \"$h\" ] && sh < \"$h\"; done ) >> /tmp/hooks.log 2>&1 &"
        ));
        assert!(script.contains("echo $$ > /tmp/rootd.pid"));
        assert!(script.contains("chsmack -a User /tmp/rootd.pid"));
        assert!(script.contains("OUT=/tmp/root.out"));
        assert!(script.contains("CMD=/tmp/root.cmd"));
        assert!(script.contains("JOB=/tmp/root.job"));
        assert!(script.contains("\"#END\""));
        assert!(script.contains("echo \"__rc=$?\" >> \"$OUT\""));
        assert!(script.contains("date +%s > \"$HB\""));
        assert!(script.contains("chsmack -a User \"$HB\""));
        assert!(script.contains("HFedorovskyi"));
    }

    #[test]
    fn the_hook_mounts_the_assets_and_starts_tfhost() {
        let hook = tizenforge_hook(DEFAULT_BASE, DEFAULT_ASSET_DIR);
        assert_posix("50-tizenforge.sh", &hook);
        assert!(hook.contains("BASE=/opt/usr/home/owner"));
        assert!(hook.contains("ASSET_DIR=/opt/usr/home/owner/tizenforge-root"));
        assert!(hook.contains(EXPECTED_MARKER));
        assert!(hook.contains(DONE_MARKER));
        assert!(hook.contains("for asset in \"$ASSET_DIR\"/*; do"));
        assert!(hook.contains("mount --bind \"$asset\" \"$asset\""));
        assert!(hook.contains("mount -o remount,ro,bind \"$asset\""));
        assert!(!hook.contains("mount --bind \"$ASSET_DIR\""));
        assert!(hook.contains(
            "$ASSET_DIR/tfhost --library $ASSET_DIR/libtizenforge_root_service.so --base-dir $ASSET_DIR --data-dir $BASE/tizenforge-root-data -- /run/tizenforge-root.sock"
        ));
        assert!(hook.contains("TIZENFORGE_TFHOST"));
        assert!(hook.contains("run-tfhost"));
        assert!(hook.contains("while true; do start_root_service; sleep 2; done"));
        assert!(!hook.contains("tizenforge-root-reconcile.sock"));
        assert!(hook.contains(DEFAULT_HOOK_NAME));
        assert!(hook.contains("HFedorovskyi"));
    }

    #[test]
    fn scripts_use_the_custom_base() {
        let config = Config {
            base: "/tmp/t3-base".to_string(),
            asset_dir: "/tmp/t3-base/assets".to_string(),
            ..Config::default()
        };
        let scripts = Scripts::from_config(&config);
        assert!(scripts.rootinject_sh.contains("BASE=/tmp/t3-base"));
        assert!(scripts.rootd_sh.contains("BASE=/tmp/t3-base"));
        assert!(
            scripts
                .rootinject_service
                .contains("/tmp/t3-base/rootinject.sh")
        );
        assert!(scripts.hook.contains("ASSET_DIR=/tmp/t3-base/assets"));
        assert!(
            scripts
                .hook
                .contains("--data-dir $BASE/tizenforge-root-data")
        );
        assert!(!scripts.rootinject_sh.contains("@BASE@"));
        assert!(!scripts.hook.contains("@ASSET_DIR@"));
    }
}
