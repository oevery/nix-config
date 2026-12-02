cask "qysg" do
  require "utils/curl"

  # GitCode 混排各平台的发布记录，最新的标签可能只有移动端安装包。
  releases = []
  1.step do |page|
    response = ::Utils::Curl.curl_output(
      "--fail", "--silent", "https://api.gitcode.com/api/v5/repos/q9uo123/qysg/releases?per_page=100&page=#{page}",
      connect_timeout: 5, max_time: 20, retries: 1
    )
    raise "无法获取轻悦时光发布记录（第 #{page} 页）" unless response.success?

    entries = JSON.parse(response.stdout)
    releases.concat(entries)
    break if entries.size < 100
  end

  candidates = releases.filter_map do |entry|
    tag = entry.fetch("tag_name")
    next if entry["prerelease"] || entry["draft"] || !tag.match?(/\A\d+(?:\.\d+)+\z/)

    disks = entry.fetch("assets").select { |asset| asset.fetch("name").end_with?(".dmg") }
    [tag, disks] unless disks.empty?
  end
  tag, disks = candidates.max_by { |candidate, _| ::Version.new(candidate) }
  raise "未找到轻悦时光 macOS 正式版" unless tag
  raise "轻悦时光发布了多个 DMG，请核对架构" unless disks.one?

  disk = disks.first
  checksum = disk.fetch("digest").to_s[/\Asha256:([0-9a-f]{64})\z/, 1]
  raise "轻悦时光 DMG 缺少有效的 SHA-256" unless checksum

  version tag
  sha256 checksum
  url disk.fetch("browser_download_url")
  name "轻悦时光"
  desc "E-book reader"
  homepage "http://down.qread.xyz/download/macos"

  app "轻悦时光.app"
end
