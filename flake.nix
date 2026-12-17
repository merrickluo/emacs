{
  description = "GNU Emacs with an experimental GPUI (Rust) frontend";

  # Uncomment after creating your Cachix binary cache and replacing <public-key>:
  # nixConfig = {
  #   extra-substituters = [ "https://emacs-gpui.cachix.org" ];
  #   extra-trusted-public-keys = [ "emacs-gpui.cachix.org-1:<public-key>" ];
  # };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, fenix }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          emacs-gpui-lib = pkgs.callPackage ./nix/gpui-lib.nix { };
          emacs-gpui = pkgs.callPackage ./nix/package.nix {
            inherit emacs-gpui-lib;
          };
        in
        {
          inherit emacs-gpui emacs-gpui-lib;
          default = emacs-gpui;
        });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/emacs";
        };
      });

      overlays.default = final: _prev: rec {
        emacs-gpui-lib = final.callPackage ./nix/gpui-lib.nix { };
        emacs-gpui = final.callPackage ./nix/package.nix {
          inherit emacs-gpui-lib;
        };
      };

      devShells = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          isLinux = pkgs.stdenv.hostPlatform.isLinux;
          isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
          baseFontsConf = pkgs.makeFontsConf {
            fontDirectories = [ pkgs.dejavu_fonts ];
          };
          fontsConf = pkgs.writeText "gpui-fonts.conf" ''
            <?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
            <fontconfig>
              <include>${baseFontsConf}</include>
              <dir>/run/current-system/sw/share/X11/fonts</dir>
              <dir>/run/current-system/sw/share/fonts</dir>
              <dir>~/.local/share/fonts</dir>
              <dir>~/.fonts</dir>
              <dir>~/.guix-home/profile/share/fonts</dir>
              <include ignore_missing="yes">~/.config/fontconfig/fonts.conf</include>
              <include ignore_missing="yes">~/.config/fontconfig/conf.d</include>
            </fontconfig>
          '';
          rustToolchain = fenix.packages.${system}.stable.withComponents [
            "cargo"
            "clippy"
            "rust-src"
            "rustc"
            "rustfmt"
          ];
          runtimeLibs = pkgs.lib.makeLibraryPath [
            pkgs.vulkan-loader
            pkgs.wayland
            pkgs.libxkbcommon
            pkgs.libxcb
            pkgs.libxcb-wm
            pkgs.libx11
            pkgs.libxcursor
            pkgs.libxi
            pkgs.libxrandr
            pkgs.mesa
            pkgs.libglvnd
            pkgs.freetype
            pkgs.fontconfig
            pkgs.alsa-lib
            pkgs.openssl
            pkgs.zstd
          ];
        in
        {
          default = pkgs.mkShell {
            hardeningDisable = pkgs.lib.optionals isLinux [ "fortify" ];

            nativeBuildInputs =
              with pkgs;
              [
                # Emacs build tools
                autoconf
                automake
                pkg-config
                texinfo
                gnumake
                git
                cmake

                # Rust & FFI tooling
                rustToolchain
                fenix.packages.${system}.rust-analyzer
                rust-cbindgen
                llvmPackages.libclang
                llvmPackages.clang-unwrapped
              ]
              ++ pkgs.lib.optionals isLinux [ gdb ]
              ++ pkgs.lib.optionals isDarwin [ darwin.sigtool ];

            buildInputs =
              with pkgs;
              [
                # Core Emacs libraries
                ncurses
                gnutls
                zlib
                libxml2
                sqlite
                tree-sitter
                gmp
                harfbuzz
                libpng
                libjpeg
                giflib
                libtiff
                librsvg
                libwebp
                expat
              ]
              ++ pkgs.lib.optionals isLinux [
                # GPUI Linux build & runtime dependencies
                freetype
                fontconfig
                vulkan-loader
                vulkan-headers
                libxkbcommon
                wayland
                wayland-protocols
                libxcb
                libxcb-wm
                libx11
                libxcursor
                libxi
                libxrandr
                mesa
                libglvnd
                alsa-lib
                openssl
                zstd
              ];

            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            RUST_SRC_PATH = "${rustToolchain}/lib/rustlib/src/rust/library";

            shellHook = pkgs.lib.optionalString isLinux ''
              if [ -z "''${FONTCONFIG_FILE:-}" ] && [ ! -e /etc/fonts/fonts.conf ]; then
                export FONTCONFIG_FILE="${fontsConf}"
              fi
              gpui_runtime_libs="${runtimeLibs}"
              if [ -d /run/opengl-driver/lib ]; then
                gpui_runtime_libs="/run/opengl-driver/lib:$gpui_runtime_libs"
              fi
              export LD_LIBRARY_PATH="$gpui_runtime_libs''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              unset gpui_runtime_libs
            '';
          };
        });
    };
}
