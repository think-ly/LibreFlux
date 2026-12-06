{
  lib,
  rustPlatform,
  makeWrapper,
  glib,
  dbus,
  libGL,
  libxkbcommon,
  wayland,
  xorg,
}:

let
  manifest = (lib.importTOML ../../Cargo.toml).package;
  # Loaded at runtime by the window (winit/glutin)
  runtimeLibs = [
    libGL
    libxkbcommon
    wayland
    xorg.libX11
    xorg.libXcursor
    xorg.libXi
    xorg.libXrandr
  ];
in
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  src = lib.cleanSource ../..;
  cargoLock.lockFile = ../../Cargo.lock;

  nativeBuildInputs = [ makeWrapper ];

  postInstall = ''
    install -Dm644 assets/io.github.think_ly.LibreFlux.desktop -t $out/share/applications
    install -Dm644 assets/io.github.think_ly.LibreFlux.svg -t $out/share/icons/hicolor/scalable/apps
    install -Dm644 assets/io.github.think_ly.LibreFlux.metainfo.xml -t $out/share/metainfo

    # gsettings (GNOME) and dbus-send (KDE) are called at runtime
    wrapProgram $out/bin/libreflux \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs} \
      --prefix PATH : ${
        lib.makeBinPath [
          glib
          dbus
        ]
      }
  '';

  meta = {
    description = manifest.description;
    homepage = "https://github.com/think-ly/LibreFlux";
    license = with lib.licenses; [
      mit
      asl20
    ];
    mainProgram = "libreflux";
    platforms = lib.platforms.linux;
  };
}
