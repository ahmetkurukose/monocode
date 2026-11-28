# Redis — uygulama planı

Database görünümüne PostgreSQL ve MongoDB'nin yanına üçüncü tür olarak **Redis**.
Amaç cache'i arayüzde görmek: key'leri gezmek, değerleri okumak, komut çalıştırmak,
sunucunun durumunu izlemek ve gerektiğinde düzenlemek.

Durum: MVP uygulandı (bu dokümandaki kapsam, pickle çözücü dahil). Branch `CLL/redis_cache_ui`.

## 1. Kararlar

| Karar | Seçim | Neden |
|---|---|---|
| Yer | `DbKind::Redis`, Database görünümünde | Diyalog, tünel, footer, proje ataması, konsol, grid, geçmiş ve export hazır; yeniden yazılmaz. |
| Sürücü | `redis` 1.x (`tokio-comp`), `MultiplexedConnection` | Kararlı sürüm (2.0 henüz RC); paylaşılan tokio runtime'da çalışır. |
| Topoloji | yalnızca tek sunucu (standalone) | İhtiyaç bu. Cluster / Sentinel / TLS kapsam dışı; uzak sunucuya tünelle gidilir. |
| Kimlik | isteğe bağlı ACL kullanıcısı + şifre (anahtarlıkta), `AUTH`; varsayılan db `Database` alanından (boşsa 0) | Diğer türlerle aynı alanlar. |
| Salt okunur | istemci tarafında komut sınıflandırma | Redis'te oturum düzeyinde read-only yok. Bağlanınca `COMMAND INFO` bayrakları (`write`, `admin`, `dangerous`) bir kez alınır; bilinmeyen komut yazma sayılır. Read-only kaynakta yazma reddedilir. |
| Tehlikeli komutlar | onayla çalışır | `FLUSHDB`, `FLUSHALL`, `KEYS`, çok key'li `DEL`/`UNLINK`, `CONFIG SET`, `SHUTDOWN`, `DEBUG`, `SCRIPT FLUSH`… Mevcut "geniş kapsamlı yazma" onay akışı (`vet`). |
| Key listeleme | her zaman `SCAN` (`COUNT 1000`), asla `KEYS` | Büyük cache'te sunucuyu bloklamaz. |
| Değer formatı | metin / JSON (pretty) / Python pickle → JSON / ikili ise `\xHH` | Flask-Caching (`!` + pickle) ve Django gibi önbellekler değerleri pickle olarak tutar. Pickle çalıştırılmadan okunur: global ve çağrılar veri olarak kalır (`{"__class__": …}`); `datetime`, `date`, `time`, `timedelta`, `Decimal`, `UUID`, `OrderedDict`, `set`, `bytes` okunur biçimde gösterilir. msgpack, gzip kapsam dışı. |
| Sınır | mevcut satır sınırı (500, ayarlanabilir) | Koleksiyonlar `HSCAN` / `SSCAN` / `LRANGE` / `ZRANGE` / `XRANGE` ile sayfalı. |
| Ajanlar | MVP'de Redis kaynakları ajanlara gösterilmez | `monocode_db` desteği tur 2. |

## 2. Kapsam

### MVP

**Bağlantı.** New data source → Redis: Name, Host, Port (6379), User (isteğe bağlı),
Password, Database (0), Read-only, Color, Comment, tünel ve **key ayırıcı** (varsayılan `:`).
Test Connection `PING` + sürüm gösterir.

**Ağaç.**
```
▾ local-redis
  ▸ Consoles
  ▸ Server
  ▾ db0 · 15 191 keys
      [filtre: user:*        ]
    ▾ user: · 1 204
        user:42        hash   ⏱ 3h
        user:43        string
    ▸ session: · 9 850
      config           string
      … Load more (5 000 / 15 191)
  ▸ db3 · 12 keys
```
- Yalnızca key'i olan veritabanları ve varsayılan db gösterilir; bağlam menüsünde "Show empty databases".
- db altında key'ler ayırıcıya göre klasörlenir; klasörde key sayısı, key'de tip rozeti ve TTL.
- `SCAN` ile ilk 5 000 key, sonra **Load more**. db düğümündeki filtre bir `MATCH` deseni
  (`user:*`) ile taramayı yeniden başlatır.

**Key görüntüleyici.** Key'e tıklayınca sonuç alanında üst şerit (tip, TTL, `MEMORY USAGE`,
encoding, uzunluk) ve değer:

| Tip | Gösterim |
|---|---|
| string | önizleme (JSON pretty / metin / hex) |
| hash | `field` · `value` grid (`HSCAN`) |
| list | `index` · `value` (`LRANGE`, sayfalı) |
| set | `member` (`SSCAN`) |
| zset | `member` · `score` (`ZRANGE … WITHSCORES`, sayfalı) |
| stream | `id` · `field` · `value` (`XRANGE … COUNT`) |
| modül tipleri (ReJSON vb.) | tip adı ve uygun ham komut önerisi |

Hücreye çift tık mevcut önizleme panelini açar (JSON pretty-print).

**Konsol.** redis-cli sözdizimi: satır başına bir komut, `"…"` (kaçışlarla) ve `'…'` tırnak,
`#` ile başlayan satır yorum. `Cmd+Enter` imleçteki satırı, `Cmd+Shift+Enter` tümünü çalıştırır.
Yanıt grid'e dönüşür: string → `value`; integer → `integer`; dizi → `#` · `value`;
`HGETALL` / `CONFIG GET` gibi çiftler ve RESP3 map → `field` · `value`; nil → `NULL`;
hata → hata paneli. `SELECT n` yalnızca o konsolun bağlantısını değiştirir.
Renklendirme: komut adı, string, sayı. Tamamlama: komut adları ve taranmış key adları.
İptal (`Esc`): bloklayan komutlarda (`BLPOP` vb.) bağlantıyı düşürür.

**Sunucu bilgisi.** Ağaçta **Server** düğümü:
- Özet şeridi: sürüm, uptime, kullanılan / maksimum bellek, eviction politikası,
  bağlı istemci, ops/sn, hit oranı, toplam key.
- `INFO` bölüm · anahtar · değer grid'i (Server, Memory, Clients, Stats, Persistence, Keyspace…).
- `SLOWLOG GET 50` grid'i. Yenile düğmesi.

**Düzenleme** (read-only kapalı kaynaklarda):
- Key menüsü: Delete (onaylı), Rename, Set TTL / Persist, Copy key name.
- string: değeri düzenle (`SET … KEEPTTL`).
- hash: field ekle / düzenle / sil.
- list: değer düzenle (`LSET`), ekle (`RPUSH`), sil (`LREM … 1`).
- set: ekle / sil. zset: ekle / skor değiştir / sil.
- Yeni key (tip seçerek).
- Klasör menüsü: "`user:*` key'lerini sil" → önce `SCAN` ile sayı gösteren onay, sonra `UNLINK`.
- Her düzenleme komutu geçmişe yazılır.

### Tur 2 (bu planda yok)
- Ajan erişimi: `monocode_db` MCP'de Redis (salt okunur komutlar, key tarama).
- Cluster, Sentinel, TLS.
- msgpack / gzip çözücüler.
- Pub/Sub ve `MONITOR` ile canlı izleme; key boyut analizi (bigkeys, bellek dağılımı).
- "Find existing connections" ile Redis keşfi.

## 3. Mimari

```
crates/monocode-core/src/db/redis/
  mod.rs        RedisConnection: connect (AUTH, SELECT), execute, cancel, version,
                databases, scan, key_meta, key_page, komut bayrakları önbelleği
  parse.rs      redis-cli tokenizer, satır bölme, at_cursor
  reply.rs      redis::Value → QueryResult; bayt → metin / hex; JSON tespiti
  pickle.rs     pickle'ı çalıştırmadan JSON'a çeviren küçük yığın makinesi
  classify.rs   okuma / yazma / tehlikeli sınıflandırma
  info.rs       INFO ve SLOWLOG ayrıştırma
  tests.rs

crates/monocode-core/src/db/conn.rs    Connection::Redis(RedisConnection) dağıtımı
crates/monocode-core/src/db/source.rs  DbKind::Redis (6379, ".redis", "#"), key_separator alanı
crates/monocode-core/src/db_bridge.rs  Redis kaynakları ajanlara gösterilmez

crates/monocode-gpui/src/database/
  redis.rs      editör renkleri, tamamlama, key ağacı (önek ağacı), key açma / sayfa komutları
  redis_view.rs key şeridi, sunucu bilgisi paneli, düzenleme diyalogları
crates/monocode-gpui/src/database.rs   TreeRow: RedisDb, RedisFolder, RedisKey, RedisServer, RedisMore
crates/monocode-gpui/src/database/dialog.rs  Redis alanları
```

Tüm Redis işi tokio runtime'da; GPUI iş parçacığı yalnızca sonucu alır (diğer türlerle aynı kalıp).
Key ağacı bellekte tutulur; tarama tembel, yalnızca açılan db için çalışır.

## 4. Testler

- Birim (`monocode-core`): tokenizer (tırnak, kaçış, yorum), yanıt → `QueryResult`,
  sınıflandırma, `INFO` ayrıştırma, önek ağacı.
- Entegrasyon: `MONOCODE_TEST_REDIS=host:port` tanımlıysa gerçek Redis'e karşı bağlantı, `SCAN`,
  key sayfaları, read-only reddi. Geliştirmede geçici bir `redis-server` (ayrı port, geçici dizin)
  kullanılır; testler yalnızca bu geçici sunucuya yazar.
- `monocode-gpui`: Redis ağaç satırları, diyalogda tür değişimi.

## 5. İş paketleri

| # | Paket | Çıktı |
|---|---|---|
| 1 | `DbKind::Redis`, `RedisConnection`, execute, yanıt dönüşümü | konsoldan komut çalışıyor (core testleri) |
| 2 | Sınıflandırma, `INFO`, `SCAN`, key meta ve sayfaları | read-only reddi, key verisi (core testleri) |
| 3 | Diyalog ve ağaç (db, klasörler, key'ler, Load more, filtre) | ağaç geziliyor |
| 4 | Key görüntüleyici, konsol renk ve tamamlama | değerler okunuyor |
| 5 | Sunucu bilgisi paneli | INFO / slowlog görünüyor |
| 6 | Düzenleme eylemleri ve onaylar | key düzenleniyor |
| 7 | `native:check`, derleme, kurulum, elle deneme | MVP tamam |

Her paketin sonunda derleme, clippy ve ilgili testler geçer. Commit ve push yalnızca istendiğinde.

## 6. Uygulama notları

- **Bağlantı başına db.** `RedisConnection`, kullandığı her db için ayrı bir multiplexed bağlantı
  tutar; konsoldaki `SELECT n` sunucuya gitmez, yalnızca o konsolun komutlarının gideceği db'yi
  değiştirir. Ağaç, konsol başka db'deyken de tarayabilir. Bir key sayfası `SELECT n` satırıyla
  başlar, böylece hangi db'den okunduğu açıktır.
- **İptal.** `Esc` çalışan komutu bırakır ve o db'nin bağlantısını düşürür (bloklayan `BLPOP`
  bağlantıyı tutmasın); sonraki komut yeniden bağlanır.
- **Konsolda çalışmayanlar.** `SUBSCRIBE` ailesi, `MONITOR`, `SYNC`, `MULTI`/`EXEC`, `AUTH`,
  `HELLO`, `QUIT`, `RESET`: bağlantıyı tutar ya da değiştirirler.
- **Sınıflandırma.** Okuma komutlarının listesi `commands.rs`'te; listede olmayan her komut yazma
  sayılır. Onay isteyenler: `FLUSHALL`, `FLUSHDB`, `KEYS`, `SHUTDOWN`, `SWAPDB`, `CONFIG SET`,
  `SCRIPT FLUSH`, `CLIENT KILL`, `ACL SETUSER`, `DEBUG`, replikasyon komutları.
- **Büyük koleksiyonlar.** 10 000 elemandan büyük hash ve set'ler `HGETALL`/`SMEMBERS` yerine
  `HSCAN`/`SSCAN` ile ilk parçasıyla açılır; list ve zset ofsetle sayfalanır.
- **Ajanlar.** `db_bridge` Redis kaynaklarını listelemez; diyalogda Agents satırı gizlidir.

## 7. Doğrulama (2026-11-28)

- `monocode-core`: 18 Redis testi; bağlantı, `SCAN`, key meta, read-only reddi, iptal ve
  `SELECT` geçici bir `redis-server`'a (`MONOCODE_TEST_REDIS=127.0.0.1:6390`) karşı geçti.
- `monocode-gpui`: ağaç (db'ler, klasörler, key'ler, Load more), menüler ve key sayfası testleri.

