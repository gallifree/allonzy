{
  description = "Allonzy: share one mouse and keyboard between computers";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      forAllSystems = lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          linux = pkgs.stdenv.hostPlatform.isLinux;
          # opened at run time, so the linker does not find them by itself
          runtimeLibs = with pkgs; [
            libGL
            libxkbcommon
            wayland
            libx11
            libxcursor
            libxi
            libxrandr
            libxcb
            fontconfig
          ];
        in
        rec {
          default = allonzy;
          allonzy = pkgs.rustPlatform.buildRustPackage {
            pname = "allonzy";
            version = (lib.importTOML ./Cargo.toml).package.version;
            src = lib.cleanSource ./.;
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = [ pkgs.pkg-config pkgs.makeWrapper ];
            buildInputs = lib.optionals linux (with pkgs; [ libx11 libxtst fontconfig ]);
            # tests already run in rust.yml
            doCheck = false;

            postInstall = lib.optionalString linux ''
              install -Dm644 mu.gallifree.Allonzy.desktop -t $out/share/applications
              install -Dm644 resources/mu.gallifree.Allonzy.svg -t $out/share/icons/hicolor/scalable/apps
              wrapProgram $out/bin/allonzy \
                --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
            '';

            meta = {
              description = "Software KVM: share one mouse and keyboard between computers";
              license = lib.licenses.gpl3Plus;
              mainProgram = "allonzy";
            };
          };
        });

      homeManagerModules.default = import ./nix/hm-module.nix self;
    };
}
