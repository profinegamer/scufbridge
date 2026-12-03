# Maintainer: Shy moth <profinegamer@users.noreply.github.com>
pkgname=scufbridge
pkgver=0.1.0
pkgrel=1
pkgdesc="Compatibility layer that makes the SCUF Envision Pro controller work on Linux"
arch=('x86_64')
url="https://github.com/profinegamer/scufbridge"
license=('MIT')
depends=('glibc')
makedepends=('cargo')
source=("$pkgname-$pkgver.tar.gz::$url/archive/v$pkgver.tar.gz")
sha256sums=('SKIP')

prepare() {
  cd "$pkgname-$pkgver"
  export RUSTUP_TOOLCHAIN=stable
  cargo fetch --locked --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
  cd "$pkgname-$pkgver"
  export RUSTUP_TOOLCHAIN=stable
  cargo build --release --frozen
}

check() {
  cd "$pkgname-$pkgver"
  export RUSTUP_TOOLCHAIN=stable
  cargo test --release --frozen
}

package() {
  cd "$pkgname-$pkgver"
  install -Dm755 "target/release/$pkgname" "$pkgdir/usr/bin/$pkgname"
  # The shipped unit points at /usr/local/bin (the install.sh location);
  # adjust it for this package's /usr/bin install.
  sed 's|/usr/local/bin/scufbridge|/usr/bin/scufbridge|' scufbridge.service > scufbridge.pkg.service
  install -Dm644 scufbridge.pkg.service "$pkgdir/usr/lib/systemd/user/scufbridge.service"
  install -Dm644 99-scufbridge.rules "$pkgdir/usr/lib/udev/rules.d/99-scufbridge.rules"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
}
