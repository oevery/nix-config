cask "multica-desktop" do
  version "0.17.4"
  sha256 "26899577ff9031ec97644ea10c274be6b67beb2d61a74d3a0f4a632a6c84f676"

  url "https://github.com/multica-ai/multica/releases/download/v#{version}/multica-desktop-#{version}-mac-arm64.dmg"
  name "Multica"
  desc "Desktop client for the Multica agent workspace"
  homepage "https://multica.ai/"

  auto_updates true
  depends_on arch: :arm64, macos: :ventura

  app "Multica.app"
end
