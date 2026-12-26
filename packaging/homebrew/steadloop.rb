class Steadloop < Formula
  desc "Provider-agnostic agent continuity runtime for AI coding agents"
  homepage "https://github.com/ryeoman/steadloop"
  version "0.2.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/ryeoman/steadloop/releases/download/v0.2.0/steadloop-v0.2.0-aarch64-apple-darwin.tar.gz"
      sha256 "03e551fd05f18482e6955b60fba1972a65e165d3b006da01ab8df0dab38d8c04"
    end
  end

  def install
    bin.install "steadloop"
  end

  test do
    assert_match "steadloop 0.2.0", shell_output("#{bin}/steadloop --version")
  end
end
