# Homebrew formula for the aircurtain tap (E13-EN02-T07). Copy it into the tap repository
# (igal-abachi-dev/homebrew-tap, Formula/aircurtain.rb), then: brew install igal-abachi-dev/tap/aircurtain
# Update version and the four sha256 values from each release's .sha256 files.
class Aircurtain < Formula
  desc "Local firewall, inspector and test harness for MCP servers"
  homepage "https://github.com/igal-abachi-dev/aircurtain"
  version "0.1.0"
  license "BSD-3-Clause"

  on_macos do
    on_arm do
      url "https://github.com/igal-abachi-dev/aircurtain/releases/download/v#{version}/aircurtain-aarch64-apple-darwin.tar.xz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/igal-abachi-dev/aircurtain/releases/download/v#{version}/aircurtain-x86_64-apple-darwin.tar.xz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/igal-abachi-dev/aircurtain/releases/download/v#{version}/aircurtain-aarch64-unknown-linux-musl.tar.xz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/igal-abachi-dev/aircurtain/releases/download/v#{version}/aircurtain-x86_64-unknown-linux-musl.tar.xz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    bin.install "aircurtain"
    # `ac` is the short alias; the formula links it instead of shipping the launcher.
    bin.install_symlink "aircurtain" => "ac"
  end

  def caveats
    <<~EOS
      macOS ships /usr/sbin/ac (connect-time accounting). Which `ac` runs depends on the
      order of your PATH; if `ac --version` doesn't print aircurtain, use `aircurtain`, or
      put #{HOMEBREW_PREFIX}/bin before /usr/sbin.
    EOS
  end

  test do
    assert_match "aircurtain #{version}", shell_output("#{bin}/aircurtain --version")
    assert_match "aircurtain #{version}", shell_output("#{bin}/ac --version")
  end
end
