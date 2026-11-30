{ pkgs, fenix }:

let
  inherit (pkgs) lib rustPlatform;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
    ];
  };
  workspace = (lib.importTOML ../Cargo.toml).workspace;
  inherit (workspace.package) version;
  sunhookCrate = lib.findFirst (
    crate: crate.name == "sunhook-sys"
  ) null (lib.importTOML ../Cargo.lock).package;
  sunhook = builtins.fetchGit {
    url = workspace.dependencies.sunhook-sys.git;
    rev = lib.last (lib.splitString "#" sunhookCrate.source);
  };
  cargoDeps = rustPlatform.importCargoLock {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };
  buildCli =
    pname:
    let
      packageFlags = [
        "-p"
        pname
      ];
    in
    rustPlatform.buildRustPackage {
      inherit
        pname
        src
        version
        cargoDeps
        ;
      nativeBuildInputs = [ pkgs.llvmPackages.clang ];
      cargoBuildFlags = packageFlags;
      cargoTestFlags = packageFlags;
      # Nix vendors sunhook-sys without the sibling C source tree its build script reads.
      postUnpack = ''
        ln -s ${sunhook}/shadowhook shadowhook
      '';
      meta.mainProgram = pname;
    };
in
rec {
  default = patcher;
  patcher = buildCli "patcher";
  sigscan = buildCli "sigscan";
  patcher-web = pkgs.callPackage ./patcher-web.nix {
    inherit
      fenix
      src
      version
      cargoDeps
      ;
  };
  plugins = pkgs.callPackage ./plugins.nix {
    inherit fenix version;
    pluginPack = buildCli "plugin-pack";
  };
}
