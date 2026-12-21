cask "multica-desktop" do
  version "0.17.0"
  sha256 "b7c4f6db09918b4e7804b38410530b4e021a06fe6d2e9e0ddc2b76ab6d912e71"

  url "https://github.com/multica-ai/multica/releases/download/v#{version}/multica-desktop-#{version}-mac-arm64.dmg"
  name "Multica"
  desc "Desktop client for the Multica agent workspace"
  homepage "https://multica.ai/"

  auto_updates true
  depends_on arch: :arm64, macos: :ventura

  app "Multica.app"
end
