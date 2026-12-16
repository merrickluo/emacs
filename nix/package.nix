{
  lib,
  stdenv,
  src,
  apple-sdk,
  autoreconfHook,
  pkg-config,
  texinfo,
  makeWrapper,
  makeFontsConf,
  writeText,
  dejavu_fonts,
  darwin,
  patchelf,
  addDriverRunpath,
  rustc,
  cargo,
  rustPlatform,
  rustPackages_1_100 ? null,
  emacsPackagesFor,
  gettext,
  mailcap,
  mailutils,
  dbus,
  expat,
  fontconfig,
  freetype,
  giflib,
  gmp,
  gnutls,
  gpm,
  harfbuzz,
  libgccjit,
  libglvnd,
  libjpeg,
  libpng,
  librsvg,
  libselinux,
  libtiff,
  libwebp,
  libx11,
  libxcb,
  libxcb-wm,
  libxcursor,
  libxi,
  libxkbcommon,
  libxml2,
  libxrandr,
  mesa,
  ncurses,
  sqlite,
  systemdLibs,
  tree-sitter,
  vulkan-headers,
  vulkan-loader,
  wayland,
  wayland-protocols,
  zlib,

  # Boolean flags
  withNativeCompilation ? stdenv.buildPlatform.canExecute stdenv.hostPlatform,
  withCsrc ? true,
  withDbus ? stdenv.hostPlatform.isLinux,
  withGpm ? stdenv.hostPlatform.isLinux,
  withMailutils ? true,
  withSelinux ? stdenv.hostPlatform.isLinux,
  withSQLite3 ? true,
  withSystemd ? lib.meta.availableOn stdenv.hostPlatform systemdLibs,
  withTreeSitter ? true,
  withWebP ? true,
  withCompressInstall ? true,

  # Options
  siteStart ? ./site-start.el,
}:

let
  isLinux = stdenv.hostPlatform.isLinux;
  isDarwin = stdenv.hostPlatform.isDarwin;

  libGccJitLibraryPaths = [
    "${lib.getLib libgccjit}/lib/gcc"
    "${lib.getLib stdenv.cc.libc}/lib"
  ]
  ++ lib.optionals (stdenv.cc ? cc.lib.libgcc) [
    "${lib.getLib stdenv.cc.cc.lib.libgcc}/lib"
  ];

  backendPathFlags = lib.concatStringsSep " " (
    map (x: ''"-B${x}"'') (
      [
        "${lib.getLib libgccjit}/lib"
      ]
      ++ libGccJitLibraryPaths
      ++ [
        "${lib.getBin stdenv.cc.cc}/bin"
        "${lib.getBin stdenv.cc.bintools}/bin"
        "${lib.getBin stdenv.cc.bintools.bintools}/bin"
      ]
      ++ lib.optionals isDarwin [
        "${apple-sdk.sdkroot}/usr/lib"
      ]
    )
  );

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

  useRust1100 =
    rustPackages_1_100 != null && lib.versionOlder rustc.version "1.100.0";
  rustcPkg = if useRust1100 then rustPackages_1_100.rustc else rustc;
  cargoPkg = if useRust1100 then rustPackages_1_100.cargo else cargo;
  rustPlatformPkg =
    if useRust1100 then rustPackages_1_100.rustPlatform else rustPlatform;

  baseFontsConf = makeFontsConf {
    fontDirectories = [ dejavu_fonts ];
  };
  fallbackFontsConf = writeText "gpui-fonts.conf" ''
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
in
stdenv.mkDerivation (finalAttrs: {
  pname = "emacs-gpui";
  version = "32.0.50";

  inherit src;

  cargoDeps = rustPlatformPkg.importCargoLock {
    lockFile = ../rust/emacs-gpui/Cargo.lock;
  };
  cargoRoot = "rust/emacs-gpui";

  postPatch = ''
    rm -fr .git

    substituteInPlace src/Makefile.in \
      --replace-warn 'RUN_TEMACS = ./temacs' 'RUN_TEMACS = env -i ./temacs'

    substituteInPlace lisp/international/mule-cmds.el \
      --replace-warn /usr/share/locale ${gettext}/share/locale

    for makefile_in in $(find . -name Makefile.in -print); do
      substituteInPlace $makefile_in --replace-warn /bin/pwd pwd
    done

    substituteInPlace lisp/net/mailcap.el \
      --replace-fail '"/etc/mime.types"' \
                     '"/etc/mime.types" "${mailcap}/etc/mime.types"' \
      --replace-fail '("/etc/mailcap" system)' \
                     '("/etc/mailcap" system) ("${mailcap}/etc/mailcap" system)'

    sed -i 's#(tramp-compat-process-running-p "gvfs-fuse-daemon")#(tramp-compat-process-running-p "gvfs-fuse-daemon") (tramp-compat-process-running-p ".gvfsd-fuse-wrapped")#' lisp/net/tramp-gvfs.el
    sed -i 's#(tramp-process-running-p "gvfs-fuse-daemon")#(tramp-process-running-p "gvfs-fuse-daemon") (tramp-process-running-p ".gvfsd-fuse-wrapped")#' lisp/net/tramp-gvfs.el
  ''
  + lib.optionalString withNativeCompilation ''
    substituteInPlace lisp/emacs-lisp/comp.el \
      --replace-fail ${lib.escapeShellArg ''
(defcustom native-comp-driver-options
  (cond ((eq system-type 'darwin) '("-Wl,-w"))
        ((eq system-type 'cygwin) '("-Wl,-dynamicbase")))''} \
      ${lib.escapeShellArg ''
(defcustom native-comp-driver-options
  (append
   (cond ((eq system-type 'darwin) '("-Wl,-w"))
         ((eq system-type 'cygwin) '("-Wl,-dynamicbase")))
   '(${backendPathFlags}))''}
  '';

  strictDeps = true;

  nativeBuildInputs = [
    autoreconfHook
    pkg-config
    texinfo
    makeWrapper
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

  buildInputs = [
    gnutls
    (lib.getDev harfbuzz)
    libxml2
    ncurses
    zlib
    gmp
    libpng
    libjpeg
    giflib
    libtiff
    librsvg
    expat
  ]
  ++ lib.optionals isLinux [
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
  ]
  ++ lib.optionals withNativeCompilation [ libgccjit ]
  ++ lib.optionals withSQLite3 [ sqlite ]
  ++ lib.optionals withTreeSitter [ tree-sitter ]
  ++ lib.optionals withWebP [ libwebp ]
  ++ lib.optionals withDbus [ dbus ]
  ++ lib.optionals withSystemd [ systemdLibs ]
  ++ lib.optionals withSelinux [ libselinux ]
  ++ lib.optionals withGpm [ gpm ];

  propagatedUserEnvPkgs = lib.optionals withMailutils [ mailutils ];

  hardeningDisable = [ "format" ];

  preConfigure = ''
    export CARGO_HOME="$TMPDIR/cargo"
    if [ -e "$NIX_BUILD_TOP/.cargo/config.toml" ]; then
      mkdir -p "$CARGO_HOME"
      cp "$NIX_BUILD_TOP/.cargo/config.toml" "$CARGO_HOME/config.toml"
    fi
  '';

  configureFlags = [
    "--with-gpui"
    "--with-modules"
    "--disable-build-details"
    "--with-rsvg"
    "--with-png"
    "--with-jpeg"
    "--with-gif"
    "--with-tiff"
    (lib.withFeature withCompressInstall "compress-install")
    (lib.withFeature withNativeCompilation "native-compilation")
    (lib.withFeature withMailutils "mailutils")
    (lib.withFeature withTreeSitter "tree-sitter")
    (lib.withFeature withSQLite3 "sqlite3")
    (lib.withFeature withWebP "webp")
    (lib.withFeature withDbus "dbus")
    (lib.withFeature withSelinux "selinux")
    (lib.withFeature withGpm "gpm")
  ]
  ++ lib.optionals isDarwin [
    "--without-ns"
  ];

  __structuredAttrs = true;

  env = {
    CARGO_NET_OFFLINE = "true";
  }
  // lib.optionalAttrs withNativeCompilation {
    NATIVE_FULL_AOT = "1";
    LIBRARY_PATH = lib.concatStringsSep ":" libGccJitLibraryPaths;
  };

  enableParallelBuilding = true;

  installTargets = [
    "tags"
    "install"
  ];

  postInstall = ''
    mkdir -p $out/share/emacs/site-lisp
    cp ${siteStart} $out/share/emacs/site-lisp/site-start.el

    $out/bin/emacs --batch -f batch-byte-compile $out/share/emacs/site-lisp/site-start.el

    siteVersionDir=$(ls $out/share/emacs | grep -v site-lisp | head -n 1)
    rm -rf $out/share/emacs/$siteVersionDir/site-lisp
  ''
  + lib.optionalString withCsrc ''
    for srcdir in src lisp lwlib ; do
      dstdir=$out/share/emacs/$siteVersionDir/$srcdir
      mkdir -p $dstdir
      find $srcdir -name "*.[chm]" -exec cp {} $dstdir \;
      cp $srcdir/TAGS $dstdir
      echo '((nil . ((tags-file-name . "TAGS"))))' > $dstdir/.dir-locals.el
    done
  ''
  + lib.optionalString withNativeCompilation ''
    echo "Generating native-compiled trampolines..."
    $out/bin/emacs --batch --eval "(mapatoms (lambda (s) \
      (when (subr-primitive-p (symbol-function s)) (print s))))" \
      | xargs -n $((1000/NIX_BUILD_CORES + 1)) -P $NIX_BUILD_CORES \
        $out/bin/emacs --batch -l comp --eval "(while argv \
          (comp-trampoline-compile (intern (pop argv))))"
    $out/bin/emacs --batch \
      --eval "(add-to-list 'native-comp-eln-load-path \"$out/lib/emacs/$siteVersionDir/native-lisp\")" \
      -f batch-native-compile $out/share/emacs/site-lisp/site-start.el
  '';

  preFixup =
    lib.optionalString isLinux ''
      emacs_bin="$(realpath "$out/bin/emacs")"
      cleaned="$(patchelf --print-rpath "$emacs_bin" | tr ':' '\n' | { grep -Ev '^(/build|\$ORIGIN/\.\./rust/|$)' || true; } | paste -sd: -)"
      patchelf --set-rpath "$out/lib''${cleaned:+:$cleaned}" "$emacs_bin"
    ''
    + lib.optionalString isDarwin ''
      emacs_bin="$(realpath "$out/bin/emacs")"
      while IFS= read -r rp; do
        case "$rp" in
          /build/*|"$NIX_BUILD_TOP"/*|@loader_path/../rust/*)
            install_name_tool -delete_rpath "$rp" "$emacs_bin"
            ;;
        esac
      done < <(otool -l "$emacs_bin" | awk '/cmd LC_RPATH/{f=1; next} f && $1=="path"{print $2; f=0}')
      codesign -s - -f "$emacs_bin"
    '';

  postFixup = lib.optionalString isLinux ''
    emacs_bin="$(realpath "$out/bin/emacs")"
    patchelf --add-rpath "${runtimeLibs}" "$emacs_bin"
    patchelf --add-rpath "${runtimeLibs}" "$out/lib/libemacs_gpui.so"
    addDriverRunpath "$emacs_bin" "$out/lib/libemacs_gpui.so"
    wrapProgram "$emacs_bin" \
      --run 'if [ -z "''${FONTCONFIG_FILE:-}" ] && [ ! -e /etc/fonts/fonts.conf ]; then export FONTCONFIG_FILE="${fallbackFontsConf}"; fi'
  '';

  setupHook = ./setup-hook.sh;

  passthru = {
    inherit withNativeCompilation withTreeSitter;
    withXwidgets = false;
    pkgs = lib.recurseIntoAttrs (emacsPackagesFor finalAttrs.finalPackage);
  };

  meta = {
    description = "GNU Emacs with an experimental GPUI (Rust) graphical frontend";
    homepage = "https://github.com/merrickluo/emacs";
    license = lib.licenses.gpl3Plus;
    mainProgram = "emacs";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
})
