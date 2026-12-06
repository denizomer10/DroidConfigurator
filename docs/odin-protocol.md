# Odin / LOKE protokolü: tersine mühendislik notları

Kaynak: `Odin3_v3.14.4.exe` (PE32, i386, MSVC/MFC, PDB yolu `Odin3 v3.07.pdb`) ve
`SS_DL.dll` (`Odin3Home.dll`). Analiz `objdump` ve dize/çapraz referans
taramasıyla yapıldı. Bu belge yalnızca **birlikte çalışabilirlik** için
protokolü tarif eder. Samsung kodu kopyalanmadı ve dağıtılmıyor. Uygulama
`crates/dc-samsung` içinde sıfırdan yazıldı.

## Taşıma katmanı

| | |
|---|---|
| USB | VID `04E8`, PID `6601` / `685D` / `68C3`, CDC-Data arabirimi (sınıf `0x0A`), bulk IN + bulk OUT |
| Windows'ta Odin | Samsung sürücüsü cihazı COM portu yapar (`\Device\ssudmdm`, `HARDWARE\DEVICEMAP\SERIALCOMM`) ve Odin `CreateFile/WriteFile/ReadFile` kullanır |
| DroidConfigurator | Ham bulk uç noktaları (`nusb`). Linux'ta `cdc_acm` ayrılır. Windows'ta WinUSB bağlanmalı |
| Okuma zaman aşımı | 300 000 ms (`0x493E0`). Her yazmadan sonra 5 ms `Sleep` |

## El sıkışma (VA `0x434d50`)

```
host → "ODIN"  (4 bayt)
cihaz → "LOKE" (4 bayt)   farklıysa: bağlantı hatası
```

## İstek / yanıt (çekirdek rutin VA `0x4324d0`)

İmza: `rqt(kind, sub, int* params, int n, char* strA, char* strB, bool wait)`

```
istek, 1024 bayt, sıfırla doldurulmuş, LE i32
  0x000 kind     0x004 sub     0x008 params[0..9]
  0x02C strA[128]              0x0AC strB[32]
yanıt, 8 bayt
  0x0 id   (kind'ın yankısı, hata için 0xFFFFFFFF)
  0x4 değer / hata kodu
```

Odin, hata durumunda `Rqt ID: %d Fail. (Res: 0x%08X)` yazar.

## Komut tablosu (tüm çağrı noktalarından çıkarıldı)

| kind | sub | parametre | bekle | anlamı / Odin günlüğü |
|---|---|---|---|---|
| `0x64` | 0 | `[5]` host protokol sürümü | ✓ | BEGIN SESSION. Yanıt: `ver<<16 \| bayraklar`, `0x8000` = LZ4 destekli (ver ≥ 3) |
| `0x64` | 5 | `[parça_boyutu]` | ✓ | ver ≥ 2 ise. Varsayılan 1 MiB, en az 128 KiB |
| `0x64` | 2 | `[toplam_lo, toplam_hi]` | ✓ | `Total Binary size: %d M` |
| `0x64` | 3 | `[bayrak]` | ✓ | `Send lock information..` |
| `0x64` | 7 | – | ✓ | `Erase...` NAND silme |
| `0x64` | 0xA | – | ✓ | kapanış öncesi (`RTN for Sprint`) |
| `0x69` | 0 / 1 / 2 | – / `[i]` / – | ✓ / ✗ / ✓ | Cihaz bilgisi (ver ≥ 4): boyut, 500 B parçalar, son |
| `0x65` | 0 | – | ✓ | PIT yaz başlangıcı (`Set PIT file..`) |
| `0x65` | 1 | – | ✓ | PIT oku, yanıt = boyut (`Get PIT for mapping..`) |
| `0x65` | 2 | `[i]` veya `[boyut]` | ✗ / ✓ | dump: i. 500 B parça / flash: boyut, ardından ham PIT |
| `0x65` | 3 | – / `[boyut]` | ✓ | PIT aktarım sonu |
| `0x66` | 0 | – | ✓ | dosya başlangıcı |
| `0x66` | 2 | `[align128K(seq)]` | ✓ | sekans başlangıcı |
| `0x66` | 3 | `[0, seq, bin_type, dev_type, id, son_mu, 0, 0]` | ✓ | sekans sonu |
| `0x66` | 5 / 6 / 7 | LZ4 varyantları | ✓ | sıkıştırılmış aktarım (Faz 1'de host tarafında açılıyor) |
| `0x67` | 0 | – | ✓ | `RQT_CLOSE !!` oturumu kapat |
| `0x67` | 1 | – | ✓ | yeniden başlat |
| `0x67` | 2 | – | ✓ | `send REBOOT_ODIN`: download moduna geri dön |

## Dosya aktarımı (VA `0x433880`, `0x4328c0`, `0x4326c0`)

```
0x66/0
her sekans için (uzunluk = min(kalan, sekans_boyutu)):
    0x66/2 [((seq-1)>>17)+1)<<17]      ← 128 KiB'e yukarı yuvarlanır
    her parça için: TAM parça_boyutu bayt yaz (son parça sıfırla doldurulur), 8 bayt ACK oku
    0x66/3 [0, seq, pit.binary_type, pit.device_type, pit.identifier, son_mu, 0, 0]
```

Sekans boyutu PIT `device_type` alanına göre belirlenir (atlama tablosu VA `0x436410`):

| device_type | sekans boyutu |
|---|---|
| 0 (OneNAND) | `(bs<<10) * (800 / (bs>>7))`, attributes==1 ise `bs += 4*(bs>>7)` |
| 1, 2, 8 (FAT, MMC, UFS) | 30 MiB |
| 6 | 4 MiB |
| 7 | 1 MiB |
| 3, 4, 5 | desteklenmez |

## PIT

Başlık 28 bayt: magic `0x12349876`, girdi sayısı, `COM_TAR2`, CPU/BL kimliği,
LU sayısı. Girdi 132 bayt: binary_type, device_type, identifier, attributes,
update_attributes, block_size, block_count, file_offset, file_size,
partition_name[32], flash_filename[32], fota_filename[32].
Tar girdisi → bölüm eşlemesi: `.lz4` uzantısı atılmış taban ad ile
`flash_filename` büyük-küçük harf duyarsız karşılaştırılır. Eşleşmeyenler
atlanır (Odin: `Unassigned file`).

## Firmware dosyaları

`*.tar.md5` = tar + `"<md5>  <ad>\n"`. MD5 yalnızca tar baytlarını kapsar.
Dosya seçici filtreleri: BL/CSC/UMS `tar,md5,gz,tgz`, AP/CP ek olarak `smd`
(ve CP için `bin`), PIT `pit,xml`.
`SS_DL.dll` ihracatları (`Odin_SetBinaryPath`, `Odin_SetPitPath`,
`Odin_SetPacketSize`, `Odin_EnableMD5Check`, `Odin_SetOptionErase`,
`Odin_SetOptionReboot`, `Odin_StartDownload` …) aynı akışın DLL arayüzüdür.

### HOME_CSC ve download-list.txt

`HOME_CSC_*.tar.md5` içindeki `meta-data/download-list.txt`, Odin'in "verileri
koru" güncellemesinde yazdığı imajları listeler (Odin dizesi:
`skip file list for home binary`). Örneğin A505F'de `userdata.img` ve
`param.bin` listede yoktur. HOME_CSC seçiliyken listede olmayan her girdi
atlanır. Aksi halde AP içindeki `userdata.img` verileri siler.

### Linux: ModemManager

ModemManager, Download modundaki CDC portuna (`ttyACM`) AT komutları
gönderir. Bootloader bundan sonra `ODIN` el sıkışmasına yanıt vermez ve
telefon yeniden başlatılmadan düzelmez. udev kuralı bu yüzden
`ENV{ID_MM_DEVICE_IGNORE}="1"` ayarlar.

## Gerçek cihazda öğrenilenler (Galaxy A50, SM-A505F)

* **ZLP:** Paket boyutunun (512) tam katı olan her yazmadan sonra sıfır uzunluklu
  paket gönderilmeli. Gönderilmezse her yanıt bir istek geç gelir.
* **Kapatma ve yeniden başlatma:** `0x67/0` ile `0x67/1` arka arkaya gönderilmeli.
  Tek başına `0x67/0` bootloader'ı sağırlaştırır. A50 `0x67/2` (REBOOT_ODIN)
  komutunu reddeder.
* **Dosya adı olmayan PIT girdileri:** MISC, PERSISTENT, KEYREFUGE ve KEYDATA
  girdilerinin `flash_filename` alanı boş. Bootloader hedefi dosya adıyla bulur.
  Bu bölümlere yazma önce onaylanır, sonra telefonda
  `pit_flash_binary: no filename exist` çıkar ve bir sonraki dosyada oturum çöker.
  Bu yüzden bu girdiler hiç yazılmaz.
* **PERSISTENT = OEM kilidi:** OEM kilidinin açık olduğu bilgisi burada tutulur.
  Sıfırlanınca bootloader yeniden kilitlenir. Ardından aynı oturumdaki boot.img
  `Custom binary blocked by OEM lock` ile reddedildi. PERSISTENT, KEYREFUGE ve
  KEYDATA korunan bölümlerdir.
* **Çalışan kurtarma:** "An error has occurred while updating…" ekranından
  `dcflash flash --full-csc <klasör>` ile sade tam kurulum yapıldı. Ne
  Re-Partition ne NAND Erase kullanıldı. Sonuç: PASS, ardından telefon açıldı,
  recovery ve şarj animasyonu da düzeldi. Bu yüzden varsayılan kurulum CSC
  (temiz kurulum) oldu.

## Henüz uygulanmayanlar

* `0x66/5-7` sıkıştırılmış (LZ4) aktarım. Şimdilik host tarafında açılıp ham gönderiliyor.
* `0x64/3` kilit bilgisi, `0x64/0xA`, FlashLock ve T-Flash seçenekleri.
* Çoklu cihaz (Odin'in 8 portlu "multi download" modu).
