{
  lib,
  stdenv,
  pkg-config,
  patchelf,
  addDriverRunpath,
  darwin,
  rustc,
  cargo,
  rustPlatform,
  rustPackages_1_100 ? null,
  freetype,
  fontconfig,
  vulkan-loader,
  vulkan-headers,
  libxkbcommon,
  wayland,
  wayland-protocols,
  libxcb,
  libxcb-wm,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
  mesa,
  libglvnd,
  rustSrc ? lib.fileset.toSource {
    root = ../rust/emacs-gpui;
    fileset = lib.fileset.unions [
      ../rust/emacs-gpui/Cargo.toml
      ../rust/emacs-gpui/Cargo.lock
      ../rust/emacs-gpui/src
    ];
  },
}:

let
  isLinux = stdenv.hostPlatform.isLinux;
  isDarwin = stdenv.hostPlatform.isDarwin;

  useRust1100 =
    rustPackages_1_100 != null && lib.versionOlder rustc.version "1.100.0";
  rustcPkg = if useRust1100 then rustPackages_1_100.rustc else rustc;
  cargoPkg = if useRust1100 then rustPackages_1_100.cargo else cargo;
  rustPlatformPkg =
    if useRust1100 then rustPackages_1_100.rustPlatform else rustPlatform;

  runtimeLibs = lib.makeLibraryPath [
    vulkan-loader
    wayland
    libxkbcommon
    libxcb
    libxcb-wm
    libx11
    libxcursor
    libxi
    libxrandr
    mesa
    libglvnd
    freetype
    fontconfig
  ];
in
stdenv.mkDerivation {
  pname = "emacs-gpui-lib";
  version = "0.1.0";

  src = rustSrc;

  cargoDeps = rustPlatformPkg.importCargoLock {
    lockFile = ../rust/emacs-gpui/Cargo.lock;
  };

  strictDeps = true;

  nativeBuildInputs = [
    pkg-config
    rustcPkg
    cargoPkg
    rustPlatformPkg.cargoSetupHook
  ]
  ++ lib.optionals isLinux [
    patchelf
    addDriverRunpath
  ]
  ++ lib.optionals isDarwin [
    darwin.sigtool
  ];

  buildInputs = lib.optionals isLinux [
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
  ];

  env.CARGO_NET_OFFLINE = "true";

  preConfigure =
    if isDarwin then
      ''
        export CARGO_HOME="$TMPDIR/cargo"
        mkdir -p "$CARGO_HOME"

        # Upstream gpui_platform_apple 0.3.0 falls back to `cargo metadata`
        # when `../gpui` is absent, which fails offline trying to resolve
        # gpui's unvendored dev-dependency (`gpui_bench_metrics`). Point its
        # build script directly at the vendored gpui crate instead.
        vendor_dir="$NIX_BUILD_TOP/cargo-vendor-dir"
        gpui_dir="$(find "$vendor_dir" -maxdepth 1 -type d -name 'gpui-[0-9]*' | head -n 1)"
        apple_build_rs="$(find "$vendor_dir" -maxdepth 2 -path '*/gpui_platform_apple-*/build.rs' | head -n 1)"
        if [ -n "$gpui_dir" ] && [ -n "$apple_build_rs" ]; then
          chmod u+w "$apple_build_rs"
          substituteInPlace "$apple_build_rs" \
            --replace-fail 'manifest_dir.join("../gpui")' "PathBuf::from(\"$gpui_dir\")"
        fi
      ''
    else
      ''
        export CARGO_HOME="$TMPDIR/cargo"
        mkdir -p "$CARGO_HOME"
        if [ -e "$PWD/.cargo/config.toml" ]; then
          cp "$PWD/.cargo/config.toml" "$CARGO_HOME/config.toml"
        elif [ -e "$NIX_BUILD_TOP/.cargo/config.toml" ]; then
          cp "$NIX_BUILD_TOP/.cargo/config.toml" "$CARGO_HOME/config.toml"
        fi
      '';

  buildPhase = ''
    runHook preBuild
    ${if isDarwin then ''
      cargo rustc --release --offline --lib -- -C link-arg=-Wl,-install_name,@rpath/libemacs_gpui.dylib
    '' else ''
      cargo build --release --offline --lib
    ''}
    runHook postBuild
  '';

  doCheck = true;

  checkPhase = ''
    runHook preCheck
    cargo test --release --offline --lib
    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/lib"
    install -m 755 "target/release/libemacs_gpui${stdenv.hostPlatform.extensions.sharedLibrary}" "$out/lib/"
    runHook postInstall
  '';

  postFixup =
    lib.optionalString isLinux ''
      patchelf --add-rpath "${runtimeLibs}" "$out/lib/libemacs_gpui.so"
      addDriverRunpath "$out/lib/libemacs_gpui.so"
    ''
    + lib.optionalString isDarwin ''
      codesign -s - -f "$out/lib/libemacs_gpui.dylib"
    '';

  meta = {
    description = "Prebuilt Rust GPUI backend library for GNU Emacs";
    homepage = "https://github.com/merrickluo/emacs";
    license = lib.licenses.gpl3Plus;
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}
