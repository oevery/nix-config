cask "psd2live" do
  version "4.0.0"
  sha256 "d0f8248b112b272225e004b5580fe8bc0d62fe49529de58d080702a9f84b4eda"

  url "https://github.com/tsunehimatoi/psd2live/releases/download/v#{version}/PSD2Live-#{version}-macos-arm64.dmg"
  name "PSD2Live"
  desc "Create and animate Live2D models from layered artwork"
  homepage "https://github.com/tsunehimatoi/psd2live"

  depends_on arch: :arm64, macos: :ventura

  app "PSD2Live.app"
end
