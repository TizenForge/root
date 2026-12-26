{
  description = "TizenForge Root: persistent root access for TizenForge apps on Samsung TVs";

  inputs = {
    loader.url = "git+https://github.com/TizenForge/loader.git";
    platform = {
      url = "git+https://github.com/TizenForge/platform.git";
      inputs.loader.follows = "loader";
    };
  };

  outputs =
    {
      self,
      loader,
      platform,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      outputsFor =
        system:
        let
          pkgs = loader.inputs.nixpkgs.legacyPackages.${system};
          loaderLib = loader.libs.${system} or loader.lib;
          loaderPackages = loader.packages.${system};
          fonts = pkgs.runCommand "root-fonts" { } ''
            install -Dm444 -t $out \
              ${pkgs.lexend}/share/fonts/truetype/lexend/deca/LexendDeca-{Regular,SemiBold}.ttf \
              ${pkgs.jetbrains-mono}/share/fonts/truetype/JetBrainsMono-SemiBold.ttf
          '';
          library =
            pname: file:
            loaderLib.nativeLibrary {
              inherit pname;
              version = "0.2.0";
              crate = ./.;
              members = loaderLib.cargoMembers ./.;
              package = pname;
              library = file;
              platform = platform;
              glibc = loaderLib.tv.glibc;
            };
          archive = library "tizenforge-root-archive" "libtizenforge_root_archive.so";
          agent = library "tizenforge-root-agent" "libtizenforge_root_agent.so";
          session = library "tizenforge-root-session" "libtizenforge_root_session.so";
          rootServiceTizen3 = loaderLib.nativeLibrary {
            pname = "tizenforge-root-service-tizen3";
            version = "0.2.0";
            crate = ./.;
            members = loaderLib.cargoMembers ./.;
            package = "tizenforge-root-service";
            library = "libtizenforge_root_service.so";
            platform = platform;
            glibc = "2.20";
            tizen3 = true;
          };
          rootMetadata = session.metadata;
          payload = pkgs.runCommand "tizenforge-root-payload" { passthru.metadata = rootMetadata; } ''
            mkdir -p $out
            install -Dm444 ${loaderPackages.host}/TizenForge.Loader.dll $out/TizenForge.Loader.dll
            install -Dm444 ${loaderPackages.loader}/libtfloader.so $out/libtfloader.so
            install -Dm444 ${archive}/libtizenforge_root_archive.so $out/libtizenforge_root_archive.so
            install -Dm444 ${agent}/libtizenforge_root_agent.so $out/libtizenforge_root_agent.so
            install -Dm444 ${session}/libtizenforge_root_session.so $out/libtizenforge_root_session.so
          '';
          package =
            { prefix }:
            let
              ui = loaderLib.nativeApp {
                workspace = ./.;
                package = "tizenforge-root-ui";
                inherit platform;
                id = "root";
                name = "TizenForge Root";
                inherit prefix;
                env = { TIZENFORGE_ROOT_PAYLOAD_DIR = "${payload}"; };
              };
              bootstrap = loaderLib.nativeApp {
                workspace = ./.;
                package = "tizenforge-root-bootstrap-app";
                inherit platform;
                id = "root";
                name = "TizenForge Root";
                inherit prefix;
                env = { TIZENFORGE_ROOT_PAYLOAD_DIR = "${payload}"; };
              };
            in
            loaderLib.nativeApp {
              workspace = ./.;
              package = "tizenforge-root-service";
              inherit platform;
              id = "root";
              appId = "${prefix}.root.service";
              name = "TizenForge Root";
              icon = ./icon.png;
              nodisplay = true;
              service = true;
              repository = "https://github.com/TizenForge/root";
              privileges = [ "appmanager.launch" ];
              extraFiles = [
                {
                  source = fonts;
                  target = "res/app/fonts";
                }
                {
                  source = ./banner.png;
                  target = "shared/res/root-banner.png";
                }
              ];
              licenses = {
                "LexendDeca-OFL.txt" = "${pkgs.lexend.src}/OFL.txt";
                "JetBrainsMono-OFL.txt" = "${pkgs.jetbrains-mono.src}/OFL.txt";
                "THIRD-PARTY-ui.txt" = "${ui.licenseFolder}/THIRD-PARTY.txt";
                "THIRD-PARTY-bootstrap.txt" = "${bootstrap.licenseFolder}/THIRD-PARTY.txt";
              };
              metadata."http://samsung.com/tv/metadata/use.network" = "false";
              # The visible UI must be the first entry, as in SSH (Root), so the launcher shows its icon.
              extraApps = [
                {
                  appId = "${prefix}.root.ui";
                  name = "TizenForge Root";
                  icon = "root.png";
                  library = "${ui.native}/libtizenforge_root_ui.so";
                  metadata."http://samsung.com/tv/metadata/use.network" = "false";
                }
                {
                  appId = "${prefix}.root.bootstrap";
                  name = "TizenForge Root";
                  service = true;
                  library = "${bootstrap.native}/libtizenforge_root_bootstrap_app.so";
                  metadata."http://samsung.com/tv/metadata/use.network" = "false";
                }
              ];
              inherit prefix;
            };
          app = package { prefix = "io.github.tizenforge"; };
        in
        {
          lib.package = package;
          packages.${system} = {
            default = app;
            inherit (app) debug;
            root-payload = payload;
            root-service-tizen3 = rootServiceTizen3;
          };
          checks.${system} = app.checks;
          apps.${system} = app.apps;
          devShells.${system}.default = loader.devShells.${system}.default.overrideAttrs (old: {
            shellHook = (old.shellHook or "") + ''
              export TIZENFORGE_ROOT_PAYLOAD_DIR="${payload}"
            '';
          });
          formatter.${system} = loader.formatter.${system};
        };
      perSystem = map outputsFor systems;
      merged = loader.inputs.nixpkgs.lib.foldl' loader.inputs.nixpkgs.lib.recursiveUpdate { } perSystem;
      primary = outputsFor "x86_64-linux";
    in
    merged // { lib = primary.lib; };
}
