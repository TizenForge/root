use crate::shell::Result;
use tizenforge_root_core::bootstrap::{archive_host_deps, archive_host_runtime_config};

pub(crate) use tizenforge_root_core::bootstrap::Runtime;

const HOST_DLL: &[u8] = include_bytes!(concat!(
    env!("TIZENFORGE_ROOT_PAYLOAD_DIR"),
    "/TizenForge.Loader.dll"
));
const ELF_LOADER: &[u8] = include_bytes!(concat!(
    env!("TIZENFORGE_ROOT_PAYLOAD_DIR"),
    "/libtfloader.so"
));
const ARCHIVE_LIBRARY: &[u8] = include_bytes!(concat!(
    env!("TIZENFORGE_ROOT_PAYLOAD_DIR"),
    "/libtizenforge_root_archive.so"
));
const AGENT_LIBRARY: &[u8] = include_bytes!(concat!(
    env!("TIZENFORGE_ROOT_PAYLOAD_DIR"),
    "/libtizenforge_root_agent.so"
));
const SESSION_LIBRARY: &[u8] = include_bytes!(concat!(
    env!("TIZENFORGE_ROOT_PAYLOAD_DIR"),
    "/libtizenforge_root_session.so"
));

/// The files to stage for `runtime`, with a path relative to the package staging directory and the file mode.
pub(crate) fn files(runtime: Runtime) -> Result<Vec<(&'static str, Vec<u8>, u32)>> {
    Ok(vec![
        ("TizenForge.Loader.dll", HOST_DLL.to_vec(), 0o644),
        (
            "TizenForge.Loader.deps.json",
            archive_host_deps(runtime),
            0o644,
        ),
        (
            "TizenForge.Loader.runtimeconfig.json",
            archive_host_runtime_config(runtime).to_vec(),
            0o644,
        ),
        ("libtfloader.so", ELF_LOADER.to_vec(), 0o644),
        (
            "res/app/libtizenforge_root_archive.so",
            ARCHIVE_LIBRARY.to_vec(),
            0o644,
        ),
        (
            "res/app/libtizenforge_root_agent.so",
            AGENT_LIBRARY.to_vec(),
            0o644,
        ),
        (
            "res/app/libtizenforge_root_session.so",
            SESSION_LIBRARY.to_vec(),
            0o644,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_arm_soft_float_elf(data: &[u8]) -> bool {
        data.len() >= 40
            && &data[..4] == b"\x7fELF"
            && data[4] == 1
            && data[5] == 1
            && u16::from_le_bytes([data[18], data[19]]) == 40
            && u32::from_le_bytes([data[36], data[37], data[38], data[39]]) & 0x200 != 0
    }

    #[test]
    fn the_payload_has_the_dotnet_host_and_rust_files() {
        let net31 = files(Runtime::Net31).unwrap();
        assert!(is_arm_soft_float_elf(&net31[3].1));
        assert!(is_arm_soft_float_elf(&net31[4].1));
        assert!(is_arm_soft_float_elf(&net31[5].1));
        assert!(is_arm_soft_float_elf(&net31[6].1));
        assert_eq!(net31[0].0, "TizenForge.Loader.dll");
        assert_eq!(net31[1].0, "TizenForge.Loader.deps.json");
        assert_eq!(net31[2].0, "TizenForge.Loader.runtimeconfig.json");
        assert_eq!(net31[4].0, "res/app/libtizenforge_root_archive.so");
        assert_eq!(net31[5].0, "res/app/libtizenforge_root_agent.so");
        assert_eq!(net31[6].0, "res/app/libtizenforge_root_session.so");
        assert_eq!(net31[6].2, 0o644);
        assert_eq!(net31[5].2, 0o644);
        assert!(net31[0].1.starts_with(b"MZ"));
    }

    #[test]
    fn the_runtime_configs_choose_the_right_roll_forward() {
        let net31 = files(Runtime::Net31).unwrap();
        let config = std::str::from_utf8(&net31[2].1).unwrap();
        assert!(config.contains("\"rollForward\": \"LatestPatch\""));
        assert!(config.contains("\"version\": \"3.1.0\""));
        assert!(
            std::str::from_utf8(&net31[1].1)
                .unwrap()
                .contains("\".NETCoreApp,Version=v3.1\"")
        );
        assert!(
            std::str::from_utf8(&net31[1].1)
                .unwrap()
                .contains("\"TizenForge.Loader/1.0.0.0\"")
        );
        let net6 = files(Runtime::Net6).unwrap();
        let config = std::str::from_utf8(&net6[2].1).unwrap();
        assert!(config.contains("\"rollForward\": \"Major\""));
        assert!(config.contains("\"version\": \"6.0.0\""));
        assert!(
            std::str::from_utf8(&net6[1].1)
                .unwrap()
                .contains("\".NETCoreApp,Version=v6.0\"")
        );
    }
}
