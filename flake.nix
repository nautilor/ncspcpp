{
  description = "ncspcpp - ncmpcpp-style terminal Spotify client (playback via Spotify Soloist)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        ncspcpp = pkgs.rustPlatform.buildRustPackage {
          pname = "ncspcpp";
          version = "0.1.0";
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;
          meta = {
            description = "ncmpcpp-style terminal Spotify client";
            mainProgram = "ncspcpp";
            platforms = pkgs.lib.platforms.linux;
          };
        };
        default = ncspcpp;
      });

      apps = forAll (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.system}.ncspcpp}/bin/ncspcpp";
        };
      });

      # `nix develop` drops into a shell and builds the client (target/release/ncspcpp, put on PATH).
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc rustfmt clippy rust-analyzer ];
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          shellHook = ''
            export PATH="$PWD/target/release:$PATH"
            echo "ncspcpp: building (cargo build --release)..."
            if cargo build --release; then
              echo "ncspcpp: built -> $PWD/target/release/ncspcpp (on PATH, run: ncspcpp)"
            else
              echo "ncspcpp: build failed" >&2
            fi
          '';
        };
      });

      overlays.default = final: _prev: {
        ncspcpp = self.packages.${final.stdenv.hostPlatform.system}.ncspcpp;
      };

      nixosModules.default = { config, lib, pkgs, ... }:
        let
          cfg = config.programs.ncspcpp;
          toml = pkgs.formats.toml { };
        in
        {
          options.programs.ncspcpp = {
            enable = lib.mkEnableOption "ncspcpp, a terminal Spotify client";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.ncspcpp;
              defaultText = lib.literalExpression "ncspcpp.packages.\${system}.ncspcpp";
              description = "The ncspcpp package to install.";
            };
            settings = lib.mkOption {
              type = toml.type;
              default = { };
              example = lib.literalExpression ''
                {
                  client_id = "your-spotify-app-client-id";
                  soloist = {
                    autostart = true;
                    binary = "/opt/soloist/soloist";
                    device_name = "ncspcpp";
                    api_key_file = "/run/secrets/soloist-api-key";
                  };
                }
              '';
              description = ''
                System-wide defaults written to /etc/xdg/ncspcpp/config.toml.
                A per-user ~/.config/ncspcpp/config.toml takes precedence.
                Do not put secrets here (the Nix store is world-readable); use `soloist.api_key_file`.
              '';
            };
          };

          config = lib.mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ];
            environment.etc."xdg/ncspcpp/config.toml" = lib.mkIf (cfg.settings != { }) {
              source = toml.generate "ncspcpp-config.toml" cfg.settings;
            };
          };
        };

      formatter = forAll (pkgs: pkgs.nixpkgs-fmt);
    };
}
