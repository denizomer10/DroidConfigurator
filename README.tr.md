# DroidConfigurator

[English README](README.md) · Lisans: [Apache-2.0](LICENSE)

Samsung, Google Pixel ve Xiaomi cihazlar için tek bir yerden çalışan flash,
kurtarma ve yükleme aracı. Tamamı Rust ile yazıldı, arayüz Slint ile.
Linux, macOS ve Windows'ta çalışır. USB erişimi saf Rust'tır (`nusb`),
libusb gerekmez.

## Modüler yapı

```
crates/
  dc-core      cihaz modeli, VID/PID algılama tablosu, Transport ve olay/iptal soyutlamaları, VendorBackend trait'i
  dc-usb       USB tarama, hotplug, bulk transport (nusb)
  dc-samsung   Odin/LOKE protokolü (sıfırdan), PIT, .tar/.tar.md5/.zip, LZ4, MD5, flash akışı, sanal cihaz
  dc-cli       `dcflash` komut satırı
app/           Slint masaüstü uygulaması (sekmeler: Samsung / Pixel / Xiaomi)
docs/          odin-protocol.md: tersine mühendislik notları
packaging/     Linux udev kuralı
```

Yeni bir üretici eklemek için `dc-core::VendorBackend` uygulayan bir crate
yazılır, algılama tablosuna (`dc-core/src/detect.rs`) satır eklenir ve
arayüzde bir sekme açılır.

## Durum

| Modül | Durum |
|---|---|
| Samsung Download modu (Odin) | ✅ el sıkışma, oturum, cihaz bilgisi (model), PIT okuma/yazma, NAND erase, LZ4, çoklu sekans, MD5, yeniden başlatma |
| Otomatik algılama ve sekme geçişi | ✅ Samsung / Pixel / Xiaomi (fastboot, ADB, EDL VID/PID) |
| Tek dosya (zip) otomatik kurulum | ✅ BL/AP/CP/CSC otomatik atanır, varsayılan CSC (temiz kurulum), HOME_CSC isteğe bağlı |
| Gelişmiş mod | ✅ manuel BL/AP/CP/CSC/USERDATA ve PIT, Re-Partition, NAND Erase |
| Pixel fastboot ve A/B slot | ⏳ Faz 2 |
| Xiaomi fastboot / EDL | ⏳ Faz 3 |

## Derleme

Linux (Debian/Ubuntu):

```bash
sudo apt install pkg-config libfontconfig-dev
cargo build --release
```

USB erişimi (bir kez):

```bash
sudo cp packaging/linux/51-droidconfigurator.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger
```

Windows: Samsung USB sürücüsü cihazı COM portu olarak bağlar. Ham USB erişimi
için Download modundaki cihaza WinUSB bağlanmalı (ör. Zadig).

## Kullanım

```bash
cargo run --release -p droidconfigurator
cargo run --release -p dc-cli -- detect
cargo run --release -p dc-cli -- verify firmware.zip
cargo run --release -p dc-cli -- flash --simulate firmware.zip
cargo run --release -p dc-cli -- flash firmware.zip
cargo run --release -p dc-cli -- pit -o cihaz.pit
```

`--simulate` gerçek donanıma dokunmaz. Yerleşik sanal bir SM-S918B'ye flashlar.

## Güvenlik ilkeleri

* MD5 doğrulaması cihaza bağlanmadan önce yapılır. Uyuşmazlıkta cihaza tek bayt bile gönderilmez.
* Her veri parçası cihaz tarafından onaylanmalıdır. Bir hata akışı durdurur ve yeniden başlatma **yapılmaz**.
* PIT yazılmadan önce ayrıştırılır. Geçerli bir PIT değilse gönderilmez.
* Re-Partition ve NAND Erase yalnızca Gelişmiş modda açılabilir.

## Test

```bash
cargo test --workspace
```

Samsung akışı, gerçek protokolü konuşan bellek içi bir cihaza karşı uçtan uca
test edilir. Kapsanan durumlar: LZ4, 30 MiB sekans bölünmesi, hizalanmamış son
parça, PIT'te olmayan dosya, MD5 bozulması, cihaz reddi, yeniden bölümleme.

## Lisans

DroidConfigurator [Apache Lisansı 2.0](LICENSE) ile lisanslanmıştır. Aksini açıkça belirtmediğiniz sürece, projeye gönderdiğiniz katkılar da Apache-2.0 ile lisanslanır.

Masaüstü uygulaması [Slint](https://slint.dev) kütüphanesini Slint Royalty-free lisansı ile kullanır.
