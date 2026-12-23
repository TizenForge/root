# SDB sync race hook install

The `sdb-sync-race` method writes `/opt/etc/parseinfo.sh` as the SDK user through an SDB sync race. The boot hook then starts the persistent root service. The crate `tizenforge-root-bootstrap` contains `try_sdb_race`, the hook renderer and the hook backup.

The method was measured on an S90C with Tizen 7.0.0 on 2026-12-23:

- Firmware `T-PTMCDEUC-2005.3`
- Build `TIZEN-TRUNK2023-PontusM-HOTFIX-RELEASE_20261113.2`
- Physmap allowlist does not include this firmware.

## Mechanism

`sdbd` runs as the `sdk` user. Its `libsdbd_plugin.so` check `_verify_push` resolves the parent path with `realpath` and accepts paths with the prefix `/home/owner/share/tmp/sdk_tools` or `/opt/usr/home/owner/share/tmp/sdk_tools`. The check does not require a slash boundary after the prefix.

The method toggles `/home/owner/share/tmp/sdk_tools/race` between a real directory and a symbolic link to `/opt/etc`. A push to `.../race/parseinfo.sh` with mode `0777` passes the path check while `race` is a directory. The push writes `/opt/etc/parseinfo.sh` when the directory is replaced by the symbolic link before `sdbd` opens the target.

A direct symbolic-link push is refused. Pull operations check the path again and cannot read outside `sdk_tools`.

## Hook

The hook is an AWK script with the marker `TIZENFORGE-ROOT-HOOK`. The AWK syntax avoids the UEP signature check that refuses unsigned shell scripts in `/opt`.

`/usr/lib/systemd/system/AT-HUB.service` runs `/opt/etc/parseinfo.sh` as root at boot. The hook repeats the vendor write to `/proc/target_version` from the `Build` and `Model` lines of `/etc/prd_info.ini`. It then starts the supervisor from `tizenforge-root-bootstrap`, and the supervisor starts `libtizenforge_root_service.so` through the .NET host. See [lifecycle.md](lifecycle.md) and [service-protocol.md](service-protocol.md).

The UI and the hidden `<prefix>.root.bootstrap` app save the vendor hook as `tizenforge-parseinfo.sh.vendor` in the app data folder before they write the hook. The host CLI starts the hidden app through an SDB marker in `/home/owner/share/tmp/sdk_tools`. The UI restores this backup through the root service, and `tizenforge reset` restores it over SSH (Root). The new hook starts at the next TV restart.

## Selection

`tizenforge-root-shell` selects the backend in `src/shell/platform.rs`:

1. The `TIZENFORGE_ROOT_BACKEND` environment variable forces `archive`, `vddebugmenu`, `physmap` or `sdb-sync-race`.
2. The physmap firmware allowlist selects `physmap`.
3. A build date in November 2026 selects `sdb-sync-race`.
4. Other firmware uses the platform selection: Tizen 10 selects `vddebugmenu`, and other versions use the archive route.
