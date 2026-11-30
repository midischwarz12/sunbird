{
  lib,
  stdenv,
  nodejs_24,
  esbuild,
  binaryen,
  rustPlatform,
  symlinkJoin,
  fenix,
  pluginPack,
  version,
}:

let
  toolchain =
    with fenix;
    combine [
      latest.cargo
      latest.rustc
      latest.rust-src
      targets.wasm32-unknown-unknown.latest.rust-std
    ];
  pluginDeps = rustPlatform.importCargoLock { lockFile = ../plugins/Cargo.lock; };
  stdDeps = rustPlatform.fetchCargoVendor {
    name = "plugin-rust-std-deps";
    src = fenix.latest.rust-src;
    cargoRoot = "lib/rustlib/src/rust/library";
    hash = "sha256-/GgvEULBTkb/mznbBJ/dF9WRHDh9wBoM5/rwtoFSbXw=";
  };
in
stdenv.mkDerivation {
  pname = "sunbird-plugins";
  inherit version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../crates
      ../plugins
      ../wit
      ../web/plugins/platform-indicators
      ../web/tools/bundle-plugins.ts
    ];
  };

  strictDeps = true;
  nativeBuildInputs = [
    nodejs_24
    esbuild
    binaryen
    toolchain
    rustPlatform.cargoSetupHook
  ];
  # The plugin workspace rebuilds std, so Cargo uses both lockfiles' registry crates.
  cargoDeps = symlinkJoin {
    name = "cargo-vendor-dir";
    paths = [
      pluginDeps
      "${stdDeps}/source-registry-0"
    ];
  };
  cargoRoot = "plugins";
  CARGO_NET_OFFLINE = "true";
  PLUGIN_PACK = lib.getExe pluginPack;
  dontConfigure = true;

  buildPhase = ''
    runHook preBuild
    node web/tools/bundle-plugins.ts
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp -r web/plugins "$out/plugins"
    runHook postInstall
  '';
}
