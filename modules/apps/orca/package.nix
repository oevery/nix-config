{ stdenvNoCC, fetchurl }:

stdenvNoCC.mkDerivation (finalAttrs: {
  pname = "orca-server";
  version = "1.4.316";

  src = fetchurl {
    url = "https://github.com/stablyai/orca/releases/download/v${finalAttrs.version}/orca-server-linux-x64.tar.gz";
    hash = "sha256-94kn1NKkhPd0fmzPHdrjxoJSfmyNLOVqUVamtS66nRk=";
  };

  # 保留上游校验的运行时和启动脚本，使用 Debian 宿主的动态加载器。
  dontConfigure = true;
  dontBuild = true;
  dontFixup = true;
  installPhase = ''
    runHook preInstall
    mkdir -p "$out/lib/orca-server" "$out/bin"
    cp -a . "$out/lib/orca-server/"
    test -x "$out/lib/orca-server/bin/orca-ide"
    ln -s "$out/lib/orca-server/bin/orca-ide" "$out/bin/orca-ide"
    runHook postInstall
  '';

  meta.platforms = [ "x86_64-linux" ];
})
