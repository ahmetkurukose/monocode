# Redis görünümü — tasarım

Database görünümündeki Redis desteği (docs/native/redis.md) Redis'i SQL araçlarının kalıbına
sokuyor: konsol, sonuç grid'i, nesne ağacı. Redis bir anahtar–değer deposu; onu kullananların
baktığı şey key'ler, değerleri, TTL'ler, bellek ve sunucunun canlı durumu. Bu doküman Redis'e
özel bir görünümü, yaygın Redis arayüzlerinden derlenen kalıpları SOCode'un yapısına oturtarak
tanımlar.

Durum: uygulandı (bu dokümandaki kapsam). Branch `CLL/redis_cache_ui`.

## 1. Araştırma: ortak kalıplar

| Araç | Öne çıkan |
|---|---|
| Redis Insight (Redis'in kendi aracı) | Browser: liste/ağaç görünümü, namespace'e göre gruplama, tip ve desen filtresi, tip başına CRUD, değer biçimleyicileri (Unicode, JSON, MessagePack, HEX, ASCII), filtreyle toplu silme (önce sayı gösterir). Database Analysis: tip dağılımı, bellek, en büyük key'ler, en büyük namespace'ler, TTL özeti; 10 000 key örneklem + kestirim. Slow Log, Profiler (canlı komutlar), CLI/Workbench. Prod/Dev etiketi ve yıkıcı işlemde yazarak onay. |
| Tiny RDM | SCAN ile parça parça yükleme (milyonlarca key), koleksiyonlarda parçalı yükleme ve arama, özel çözücüler (msgpack, PHP…), komut kipi, slow log, canlı monitor, pub/sub, istemci listesi. |
| Another Redis Desktop Manager | Ağaç görünümü, klasör başına bellek analizi, ok tuşlarıyla gezinme, koleksiyon içi arama, JSON/MessagePack/Protobuf/Pickle/Java görüntüleyiciler, Gzip/Brotli/Deflate açma, hex görünümü, salt-okunur kip, slow log, monitor, subscribe, CLI. |

Kaynaklar: redis.io/docs/latest/develop/tools/insight, github.com/tiny-craft/tiny-rdm,
github.com/qishibo/AnotherRedisDesktopManager.

## 2. SOCode'a oturtma

| Karar | Seçim | Neden |
|---|---|---|
| Yer | Yeni proje uygulaması **Redis** (`AppView::Redis`), Database ve API'nin yanında | API görünümünün eklendiği kalıp: sol menü satırı, proje ağacında ikon, view pane. |
| Kaynaklar | Database'in `datasources.json`'ındaki Redis kaynakları; yeni kaynak aynı diyalogla | Tek bağlantı listesi, tek anahtarlık, aynı tüneller ve proje ataması. Database'teki Redis konsolu kalır. |
| Bağlantı | `monocode_core::db::redis::RedisConnection` (db başına multiplexed bağlantı) | Var olan çekirdek; Pub/Sub ve Monitor kendi bağlantılarını açar. |
| Büyük keyspace | Her zaman `SCAN`, 5 000'lik parçalar, sanal liste | Sunucuyu bloklamaz, arayüz takılmaz. |
| Prod koruması | Kaynakta **Production** bayrağı; prod'da yıkıcı işlemler key/db adını yazarak onay | Redis Insight'ın kalıbı. Read-only bayrağı ayrıca geçerli. |
| Ajanlar | Bu turda yok | docs/native/redis.md ile aynı karar. |

## 3. Düzen

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ [● local-redis ▾] [db0 ▾]  PROD  read-only   Browser Dashboard Analysis …  ⟳  │
├──────────────────────────┬────────────────────────────────────────────────────┤
│ [ara: user:*       ] [⏷] │ hash  user:42                     TTL 3h  1.2 KB   │
│ all str hash list set…   │ [Rename] [TTL] [Delete] [Copy]     ziplist          │
│ ▾ user  1 204            ├────────────────────────────────────────────────────┤
│     user:42      hash 3h │ [filter field…]                        [+ Add]     │
│     user:43      string  │ field          │ value                    │ ✎ 🗑  │
│ ▸ session  9 850         │ name           │ Ada                      │       │
│ 5 000 / 12 000 [Daha]    │ prefs          │ {"theme":"dark"}         │       │
├──────────────────────────┴────────────────────────────────────────────────────┤
│ >_ CLI  (açılır/kapanır)                                                      │
└───────────────────────────────────────────────────────────────────────────────┘
```

Sekmeler: **Browser · Dashboard · Analysis · Slow log · Clients · Pub/Sub · Monitor**; CLI alt
çekmece.

### Browser
- Arama kutusu bir `MATCH` deseni (`user:*`); boşsa tümü. Tip filtresi: all, string, hash, list,
  set, zset, stream, JSON. Ağaç / liste geçişi; ağaçta ayırıcı kaynağın ayarı (varsayılan `:`).
- Sayaç: yüklenen / toplam; **Daha fazla** sonraki SCAN parçası. Yenile taramayı baştan başlatır.
- **+ Key**: tip, ad, ilk değer, isteğe bağlı TTL.
- Sağ panel, key başlığı: tip, ad, TTL (düzenlenebilir), uzunluk, bellek, encoding; Rename,
  TTL/Persist, Delete, Copy name, Yenile.
- Değer, tipe göre:
  - **string**: çözücü seçici (Auto, Text, JSON, Pickle, Gzip/Zlib, MessagePack, Hex, Base64);
    metin/JSON ise düzenlenip `SET … KEEPTTL` ile kaydedilir.
  - **hash**: field · value tablosu, `HSCAN MATCH` ile filtre, satır başına düzenle/sil, alan ekle.
  - **list**: index · value, sayfalı `LRANGE`; düzenle (`LSET`), başa/sona ekle, sil (işaretleyip
    `LREM`).
  - **set**: member, `SSCAN` filtre, ekle/sil.
  - **zset**: member · score, sayfalı, ekle/skor değiştir/sil.
  - **stream**: id · alanlar, son girişler; giriş ekle (`XADD *`), sil (`XDEL`).
  - **JSON (ReJSON)**: `JSON.GET`, düzenleyip `JSON.SET $`.
  - Hücre değerleri de çözücüden geçer (pickle'lı hash alanları vb.).

### Dashboard
- Görünür olduğu sürece 2 sn'de bir `INFO`. Kartlar: sürüm/mod, uptime, bellek (kullanılan /
  maks / tepe), parçalanma, eviction politikası, key sayısı, bağlı istemci.
- Son 5 dakikanın çizgi grafikleri: ops/sn, kullanılan bellek, bağlı istemci, hit oranı, ağ
  giriş/çıkış (KB/sn).
- db başına keyspace tablosu.

### Analysis
- **Analiz et**: seçili db'den örneklem (varsayılan 10 000, seçenek 50 000 / tümü); `SCAN` +
  boru hattında `TYPE`, `MEMORY USAGE`, `PTTL`. Örneklem toplamdan küçükse toplama kestirim.
- Özet: örneklem/toplam, toplam ve kestirilen bellek. Tip dağılımı (adet, bellek). En büyük
  namespace'ler (ayırıcının ilk parçalarına göre; bellek ve adet). En büyük 50 key. TTL dağılımı
  (yok, < 1 sa, < 1 gün, < 1 hafta, daha uzun).
- Bir namespace ya da key'e tıklamak Browser'da onu açar.

### Slow log, Clients
- `SLOWLOG GET 128` tablosu (zaman, süre µs, komut, istemci), eşik (`slowlog-log-slower-than`),
  Yenile, Sıfırla (onaylı).
- `CLIENT LIST` tablosu (adres, ad, db, yaş, boşta, komut); istemciyi kapat (onaylı, prod'da
  yazarak).

### Pub/Sub, Monitor
- Pub/Sub: aktif kanallar (`PUBSUB CHANNELS`), desene abone ol (`PSUBSCRIBE`, ayrı bağlantı),
  canlı mesaj günlüğü (zaman, kanal, çözülmüş mesaj), Publish (yazma sayılır).
- Monitor: Başlat/Durdur (`MONITOR`, ayrı bağlantı); canlı komut akışı, metin filtresi, en çok
  5 000 satır; sunucuyu yavaşlattığı uyarısı; görünüm kapanınca durur.

### CLI
- Alt çekmece: komut satırı + çıktı günlüğü (redis-cli biçiminde), geçmiş (↑/↓), Database
  konsoluyla aynı sınıflandırma (read-only reddi, tehlikelilerde onay).

## 4. Çekirdek eklemeleri (`monocode-core/src/db/redis/`)

| Dosya | İçerik |
|---|---|
| `decode.rs` | Çözücüler: Auto, Text, JSON, Pickle, Gzip/Zlib/Deflate, MessagePack, Hex, Base64; otomatik tespit sırası pickle → sıkıştırma → UTF-8 JSON → metin → hex. |
| `msgpack.rs` | MessagePack → JSON (çalıştırma yok, derinlik ve boyut sınırlı). |
| `browse.rs` | Ham değer, `HSCAN`/`SSCAN` sayfaları (MATCH), `LRANGE`/`ZRANGE` dilimleri, `XREVRANGE`, düzenleme komutları için yardımcılar. |
| `analysis.rs` | Örneklemli bellek analizi ve gruplamalar. |
| `live.rs` | Pub/Sub ve Monitor akışları (ayrı bağlantı, durdurulabilir). |
| `source.rs` | `DataSource::production`. |

## 5. Arayüz (`monocode-gpui/src/redis_view/`)

`mod.rs` (görünüm, kaynak/db seçimi, sekmeler), `browser.rs`, `value.rs` (tip başına
düzenleyiciler), `dashboard.rs` + `chart.rs`, `analysis.rs`, `server.rs` (slow log, istemciler),
`live.rs` (pub/sub, monitor), `cli.rs`, `dialogs.rs` (giriş, onay, yazarak onay).

## 6. Uygulama notları

- **Kaynak listesi tek.** Redis görünümü `datasources.json`'ı okur, yazarken diskteki listeyi
  okuyup üzerine ekler; kaydettiğinde Database görünümü listeyi yeniden okur
  (`DatabaseView::reload_sources`), böylece iki görünüm birbirinin kaydettiğini ezmez. Diyalog
  Database'inkidir; Redis görünümünden açılınca tür seçimi kilitlidir ve **Production** anahtarı
  vardır.
- **Bağlantı.** Seçili kaynak için tek `Connection`; her yeniden bağlanmada bir nesil sayacı artar,
  eski bağlantının geç gelen yanıtları atılır. Pub/Sub ve MONITOR `live.rs`'teki ayrı
  bağlantılarda; görünüm kapanınca ya da kaynak değişince durur.
- **Formlar** sunucu kabul edene kadar açık kalır (ör. aynı adda key varsa form kapanmaz).
- **Liste öğeleri.** Liste kayabildiği (push/pop) için öğe konumuyla değil değeriyle silinir
  (`LREM key 1 değer`); düzenleme ise küçük bir Lua betiğiyle yalnızca öğe hâlâ okunan değeri
  taşıyorsa yapılır (`LINDEX` = eski değer ise `LSET`), yoksa "the item changed" hatası verir.
- **Yarışlar.** Her tarama ve değer okuması bir kimlik taşır; veritabanı, filtre ya da key
  değiştiyse geç gelen yanıt atılır. Menüler key'in kendisini tutar, listedeki sırasını değil.
- **Pickle.** Paylaşılan ve döngüsel nesneler `"<cycle>"` ile kesilir, çıktı 1 milyon JSON
  değeriyle sınırlıdır; büyük değerler arka planda bir kez çözülür.
- **Prod.** Yazarak onay Database görünümünde de geçerli: key ve klasör silme ile konsoldaki
  tehlikeli komutlar (`FLUSHDB` vb.).
- **Konsol.** Key sayfalarının başındaki `SELECT n` yalnızca o sayfa için geçerli; konsolun
  veritabanı değişmez.
- **Komut satırı** `SELECT n`'yi görünümün db seçimine çevirir; diğer komutlar seçili db'de çalışır.

## 7. Key grupları ve toplu işlemler

Bir **grup** şunlardan biridir; toplu işlem çubuğu bu sırayla ilk bulduğuna uygulanır:

1. **Seçili key'ler**: listede ⌘/ctrl-tık ekler/çıkarır, shift-tık son tıklanandan aralık seçer,
   "Choose all shown" filtreden geçen yüklü key'lerin hepsini seçer.
2. **Kayıtlı grup**: ad + `MATCH` deseni + isteğe bağlı tip, kaynakla birlikte
   `datasources.json`'da (`DataSource::key_groups`). Sol listenin üstünde "GROUPS"; tıklamak
   desenle tarar, sağ tık menüsü Düzenle / Kaldır / toplu işlemler. Grupları düzenlemek bağlantıyı
   yenilemez (`DataSource::same_connection`).
3. **Filtre**: arama kutusundaki desen ve tip filtresi ("Save as group" ile kalıcı yapılır).

Ağaçtaki klasörlerin menüsü de aynı işlemleri sunar (desen: `klasör:*`, glob karakterleri kaçışlı).

**İşlemler** (`monocode_core::db::redis::bulk`): Delete (`UNLINK`), Set TTL (`EXPIRE`), Remove TTL
(`PERSIST`), Copy names. Akış: (TTL ise saniye formu) → `SCAN … TYPE` ile sayım → onay (prod'da
desen ya da seçimde sayı yazılır) → 500'lük gruplar halinde boru hattı, ilerleme çubukta → sonuç
bildirimi ve yeniden tarama. Desen hedefleri sunucuda tarandığı için henüz yüklenmemiş key'leri de
kapsar. Read-only kaynakta çekirdek reddeder.

## 8. Doğrulama (2026-11-28)

- `monocode-core`: 25 Redis testi; koleksiyon sayfaları, analiz, `PSUBSCRIBE` ve `MONITOR`
  akışları geçici bir `redis-server`'a karşı geçti.
- `monocode-gpui`: kaynak listesi (yalnızca Redis, proje kapsamı), key satırları ve tip filtresi,
  CLI çıktısı biçimi testleri.
- Toplu işlemler: 1 200 key'lik desen (tip filtresiyle), seçili key'ler ve read-only reddi geçici
  sunucuda; seçim/grup/filtre önceliği ve grupların kaydedilip silinmesi arayüz testlerinde.

