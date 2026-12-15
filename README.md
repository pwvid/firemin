# Firemin — Rust Rewrite

> **Proyek rewrite dalam Rust dari Firemin lama** (AutoIt, 2018, oleh Rizonesoft)
> menjadi aplikasi tray modern yang jauh lebih ringan. Tujuan tetap sama persis
> seperti aslinya: **menghemat penggunaan RAM browser** dengan cara berkala
> melepaskan working set proses browser lewat `EmptyWorkingSet`.
>
> *A Rust rewrite of the legacy Firemin (AutoIt, 2018) — a lightweight system-tray
> app that periodically trims browser working sets via `EmptyWorkingSet` to save
> RAM, without the heavyweight runtime of the original.*

## Apa yang berubah dari versi lama?

| | Firemin lama (2018) | Rewrite ini (Rust) |
|---|---|---|
| Bahasa | AutoIt3 (butuh runtime/script interpreter) | Rust native, binary mandiri ±0.7 MiB |
| Cakupan browser | Fokus Firefox + proses pendukung manual | **Auto-detect semua**: Chrome, Edge, Firefox, Chromium, Brave, Opera, Vivaldi, Waterfox, LibreWolf, Zen — termasuk yang baru dibuka belakangan |
| Penghitungan RAM | Satu proses saja (multi-process browser jadi undercount) | Menjumlahkan seluruh grup proses browser (anak + proses extended seperti `plugin-container.exe`), crashpad/updater dikecualikan |
| UI | Jendela GUI penuh | **Tray-only** — ikon di system tray, menu: status RAM, Settings…, Pause, Start with Windows, Trim now, Check for updates, Install update, Quit. Halaman Settings native monochrome (font Segoe UI, label versi, daftar browser yang memindai ulang deteksi setiap dibuka, tombol Open config file & Donate). Tanpa Electron/Tauri/WebView, jadi app-nya sendiri tidak makan RAM |
| RAM proses sendiri | Puluhan MiB (runtime AutoIt) | ±8 MiB working set, ±1.6 MiB private |
| Config | `Firemin.ini` | `firemin.toml` di `%APPDATA%\Firemin\`, bisa import otomatis dari `Firemin.ini` lama |

### Isi repo ini

- **`rust/`** — kode rewrite Rust (library + 2 binary: CLI console dan tray GUI).
- **Root repo** (`Firemin.au3`, `Language/`, `Themes/`, `Docs/`, …) — snapshot
  Firemin 6.1 (2018) dipertahankan utuh sebagai referensi historis/asal-usul
  proyek, bukan kode yang dibangun lagi.

## Cara kerja

Setiap `interval_ms` (default 1000 ms) aplikasi memotret semua proses
(Toolhelp snapshot), mengelompokkan proses per profil browser, menjumlahkan
working set-nya, dan bila totalnya melewati `threshold_mb` (default **256 MB** —
jauh lebih masuk akal untuk browser modern dibanding batas 5–10 MB di versi 2018),
maka tiap proses di grup itu di-trim dengan `EmptyWorkingSet`.

> **Catatan jujur soal teknisnya:** `EmptyWorkingSet` memaksa Windows membuang
> halaman memori yang sedang idle ke pagefile. Halaman yang nanti disentuh lagi
> akan di-fault-back, jadi penghematan terasa saat browser menumpuk banyak tab/
> halaman idle (justru kondisi saat RAM terasa penuh), bukan trik menghilang
> permanen. Ini perilaku yang persis sama seperti versi AutoIt aslinya.

## Install

### Lewat installer (disarankan)

Unduh `Firemin_0.1.0_Setup.exe` dari halaman **Releases**, lalu jalankan.
Installer Inno Setup 6, per-user (tanpa admin/UAC), ke
`%LocalAppData%\Programs\Firemin\`, dengan pilihan opsional:

- *Start with Windows at logon* (autostart)
- Shortcut di desktop

Config tersimpan di `%APPDATA%\Firemin\firemin.toml`. Uninstall akan menanyakan
apakah settings juga ikut dihapus, seperti installer Firemin original.

### Portable

Salin `firemin-tray.exe` ke folder mana saja dan jalankan. Taruh `firemin.toml`
di samping exe bila ingin config ikut portable (mode ini otomatis terdeteksi).

### Dari source

Butuh [Rust](https://www.rustup.rs) (toolchain `stable-x86_64-pc-windows-gnu`
atau MSVC) dan Inno Setup 6 untuk installer:

```powershell
cd rust
cargo build --release          # menghasilkan target\release\firemin-rs.exe + firemin-tray.exe
powershell -ExecutionPolicy Bypass -File .\installer\build-installer.ps1
```

## Penggunaan CLI

Binary console `firemin-rs.exe` membawa semua mode; binary tray
`firemin-tray.exe` menjalankan mode tray yang sama tanpa jendela console.

```text
--tray                    Jalankan di system tray (default tanpa opsi lain)
--console                 Loop trim di foreground (log ke console)
--list                    Tampilkan profil browser & pemakaian memorinya
--once                    Satu kali trim pass lalu keluar
--dry-run                 Hanya laporkan, tidak benar-benar trim
--browser <path>          Pantau exe ini (bisa diulang, override config)
--interval <ms>           Interval tick (default: 1000)
--threshold <mb>          Trim hanya bila total working set profil > nilai ini
--autostart / --no-autostart   Aktifkan/nonaktifkan start otomatis Windows
--settings                Buka halaman Settings visual saat tray mulai
--check-update            Cek versi terbaru di GitHub Releases lalu keluar
--import-legacy <ini>     Import setting dari Firemin.ini lama
--init                    Buat config awal dari browser yang terdeteksi
--config <path>           Path config (default %APPDATA%\Firemin\firemin.toml)
```

Tanpa opsi apa pun, aplikasi langsung berjalan sebagai ikon tray. Klik dua kali
ikon tray = trim sekarang; klik kanan = menu tray.

## Konfigurasi (`firemin.toml`)

Dibuat otomatis pada run pertama dari browser yang terdeteksi di mesin:

```toml
interval_ms = 1000
threshold_mb = 256

[[browser]]
name = "Chrome"
exe = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"
enabled = true

[extended]
processes = ["plugin-container.exe"]
```

## Status proyek

Versi **0.2.2**: core trimming + CLI + tray + installer per-user + **halaman
Settings visual monochrome** (native Win32, tanpa webview; font Segoe UI,
label versi, daftar browser dinamis hasil pindai ulang, tombol Open config &
Donate) + **auto-update**
dari GitHub Releases (cek saat start / manual, unduh & jalankan installer
lewat menu tray). Sudah teruji (unit test + uji end-to-end pada proses nyata).
Belum ada: code signing (warning SmartScreen mungkin muncul untuk exe
installer). Lihat [CHANGELOG.md](CHANGELOG.md).

## Lisensi

- Kode Rust (folder `rust/`): **MIT** — lihat [LICENSE](LICENSE).
- Snapshot Firemin lama di root repo adalah karya asli Rizonesoft (2018) dan
  tetap tunduk pada lisensi aslinya (GPLv3, teks di `Docs/License.txt`); folder
  itu dipertahankan di repo ini murni sebagai referensi historis.
- Firemin original oleh Rizonesoft: https://www.rizonesoft.com/downloads/firemin/
