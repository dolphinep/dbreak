# Homebrew cask TEMPLATE for DBreak — not published anywhere yet.
#
# The repository is private (to be renamed dolphinep/dbreak). When a release
# exists: `cargo xtask dist` on an Apple Silicon and an Intel Mac produces
# target/dist/dbreak-<version>-macos-<arch>.dmg (+ .zip) and prints their
# SHA-256; put those below, attach the .dmg files to the GitHub release
# v<version>, then copy this file into a tap (dolphinep/homebrew-tap,
# Casks/dbreak.rb). The app is not signed or notarized yet, so macOS
# quarantines it; see docs/PLAN.md follow-ups.
cask "dbreak" do
  arch arm: "aarch64", intel: "x86_64"

  version "0.1.0"
  sha256 arm:   "0000000000000000000000000000000000000000000000000000000000000000",
         intel: "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/dolphinep/dbreak/releases/download/v#{version}/dbreak-#{version}-macos-#{arch}.dmg"
  name "DBreak"
  desc "Database IDE for PostgreSQL, MySQL and SQLite"
  homepage "https://github.com/dolphinep/dbreak"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :big_sur"

  app "DBreak.app"
  binary "#{appdir}/DBreak.app/Contents/MacOS/dbreak"

  # Workspaces, settings, history and secrets.enc (the encrypted
  # master-password file). Keychain entries (service "dbreak") are not
  # removed by Homebrew.
  zap trash: "~/.config/dbreak"
end
