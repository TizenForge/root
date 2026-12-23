use std::env;
use std::fs;
use std::path::PathBuf;

const FILES: [&str; 5] = [
    "TizenForge.Loader.dll",
    "libtfloader.so",
    "libtizenforge_root_archive.so",
    "libtizenforge_root_agent.so",
    "libtizenforge_root_session.so",
];

fn main() {
    println!("cargo:rerun-if-env-changed=TIZENFORGE_ROOT_PAYLOAD_DIR");
    println!("cargo:rerun-if-env-changed=DOCS_RS");
    if let Some(dir) = env::var_os("TIZENFORGE_ROOT_PAYLOAD_DIR") {
        let dir = PathBuf::from(dir);
        for file in FILES {
            let path = dir.join(file);
            if !path.is_file() {
                panic!(
                    "missing payload file {}; set TIZENFORGE_ROOT_PAYLOAD_DIR to a built root payload from `nix build .#root-payload --no-link --print-out-paths` or run inside `nix develop`",
                    path.display()
                );
            }
            println!("cargo:rerun-if-changed={}", path.display());
        }
        let dir = dir
            .to_str()
            .expect("TIZENFORGE_ROOT_PAYLOAD_DIR is not UTF-8");
        println!("cargo:rustc-env=TIZENFORGE_ROOT_PAYLOAD_DIR={dir}");
        return;
    }
    if env::var_os("DOCS_RS").is_some() {
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
        let dir = out.join("payload");
        fs::create_dir_all(&dir).expect("create docs payload directory");
        for file in FILES {
            fs::write(dir.join(file), b"").expect("write docs payload placeholder");
        }
        println!(
            "cargo:rustc-env=TIZENFORGE_ROOT_PAYLOAD_DIR={}",
            dir.display()
        );
        return;
    }
    panic!(
        "TIZENFORGE_ROOT_PAYLOAD_DIR is not set; run inside `nix develop`, or set it to the output of `nix build .#root-payload --no-link --print-out-paths`"
    );
}
