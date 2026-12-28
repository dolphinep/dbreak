# Homebrew cask TEMPLATE for DBreak, not published anywhere yet.
#
# Releases carry one universal .dmg under a fixed name (release.yml, decision
# D15). To publish: put the version and the SHA-256 of that .dmg (from the
# release's SHA256SUMS) below and copy this file into a tap
# (dolphinep/homebrew-tap, Casks/dbreak.rb). The app has an ad-hoc signature
# only (decision D1), so macOS quarantines it: see packaging/release-notes.md.
cask "dbreak" do
  version "0.1.2"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/dolphinep/dbreak/releases/download/v#{version}/DBreak-macos-universal.dmg",
      verified: "github.com/dolphinep/dbreak/"
  name "DBreak"
  desc "Database IDE for PostgreSQL, MySQL, MariaDB, SQLite and DuckDB"
  homepage "https://dbreak.breakfastz.dev/"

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
