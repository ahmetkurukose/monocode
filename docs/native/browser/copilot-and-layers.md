# Browser Copilot ve Layers — ürün planı

Durum: Faz A'nın kodu bitti, gerçek uygulamada denenmesi bekliyor (2026-11-28). Bağlam ve önceki kararlar `context.md`'de (K1–K70);
bu dokümanın kararları K71'den başlar.

## 1. Amaç

Browser mode'daki tarayıcı, agent açısından tam fonksiyonlu olsun:

- **Browser Copilot:** tarayıcının sağında açılan dar bir chat paneli. Kullanıcı oradan açık
  tab'ları yöneten, sayfaları okuyan, sıfırdan tarayıcı işleri yaptıran prompt'lar verir.
- **Layers:** sitelere kalıcı olarak uygulanan, kullanıcıya ait CSS + JS katmanları. Yalnız
  görünüm değil, yeni özellik de ekleyebilir (buton, kısayol, otomasyon). Agent'la bir
  oluşturucuda (Layer Creator) prompt → canlı önizleme → iterasyon → Save akışıyla yapılır.
  "Layers" arayüzde bir marka olarak geçer ("Create new Layer").

Motorun büyük kısmı hazır: `monocode_browser` MCP araçları (29 araç; snapshot/ref,
aksiyonlar, network, console, PDF, viewport), Grab ("Send to Agent"), `socode_browser`
modeli (Today, pinned, klasörler, favoriler, arşiv, split, undo), Max (tab başlığı toparlama),
`Boost` veri modeli (`crates/socode-browser/src/boosts.rs`, henüz bağlı değil).

## 2. Kararlar

| # | Konu | Karar |
|---|---|---|
| K71 | Panel oturumu | Copilot paneli açık projenin **normal bir chat oturumudur**; mevcut sağlayıcılar (Claude, Codex, ACP), MCP araçları ve transcript aynen çalışır. Panel, o oturumu dar bir görünümde gösterir; "Open in chat" ile tam görünüme geçilir. |
| K72 | Varsayılan yetki | **Hassas aksiyonlarda sor**: okuma ve gezinme serbest; form gönderme, satın alma, silme, toplu tab kapatma onay ister. Panelde mod seçilebilir: salt okuma / hassasta sor / otonom. |
| K73 | Sağlayıcı | Panelde seçilebilir; varsayılan, kullanıcının son kullandığı sağlayıcı. |
| K74 | Kapsam | Agent'ın dokunabileceği tab'lar panelde seçilir: bu tab / seçili tab'lar / tüm tab'lar / yalnız kendi açtıkları. Varsayılan: tüm tab'lar, aktif tab bağlam olarak ekli. |
| K75 | İsim | Site özelleştirmeleri arayüzde **Layers**. Kodda veri modeli şimdilik `Boost` adını korur. |
| K76 | Layer güvenliği | Agent'ın yazdığı JS kaydedilmeden önce kullanıcıya gösterilir ve onaylanır; layer yalnız kendi domain'inde (ve seçilen path'te) çalışır; JS izole dünyada (isolated world) çalışır. |

## 3. Özellik kataloğu

1. **Copilot paneli:** toolbar butonu ve kısayol, yeniden boyutlanabilen sağ panel, bağlam
   chip'leri (aktif tab, `@tab`, seçili metin, grab, screenshot), kapsam seçici, canlı aksiyon
   akışı ve sayfada vurgulama, durdur / duraklat / kontrolü al, yetki modları, space başına
   kalıcı konuşma, tam chat'e taşıma.
2. **Tab yönetimi araçları:** kopyaları kapat, konuya göre grupla, arşivle, pinle, klasöre
   taşı, klasör oluştur, yeniden adlandır, split'te aç; hepsi undo ile geri alınabilir.
3. **Okuma ve anlama:** `page_read` (sayfa → Markdown), özet ve soru-cevap, alıntıya tıklayınca
   sayfada vurgulama, çok tablı karşılaştırma, yapısal veri çıkarma (tablo/CSV/JSON dosyası).
4. **Görev yürütme:** arka plan araştırması, form doldurma, agent'ın tab'ları için renkli
   rozet ve toplu kapatma.
5. **Otomasyon:** kaydet ve tekrar oynat (tarif), sayfa izleyici, slash komutları
   (`/summarize`, `/tidy`, `/compare`, `/extract`, `/layer`), sayfa türüne göre hızlı chip'ler.
6. **Geliştirici döngüsü:** grab → "bunu düzelt" (kodu düzenle, sayfayı doğrula), konsol/ağ
   hatası için "açıkla / düzelt", responsive tarama, oturumdan Playwright testi.
7. **Güven:** sayfa içeriği güvenilmez veri; talimat vermeye çalışan sayfalar için uyarı,
   görev bazında domain allowlist, aksiyon günlüğü, adım/token bütçesi.
8. **Hafıza:** site hafızası (domain başına öğrenilen akışlar), semantik geçmiş araması.
9. **Layers:** aşağıda §5.

## 4. Fazlar

### Faz A — Copilot paneli ve tab yönetimi (MVP)
- Browser mode toolbar'ında Copilot butonu ve kısayolu; sağda yeniden boyutlanabilen panel
  (genişlik kalıcı). Sayfanın native view'ı panele yer açar.
- Panel, açık projede bir chat oturumu açar veya sürdürür (K71); sağlayıcı seçici (K73).
- Oturuma Copilot talimatı eklenir: tarayıcıyı `monocode_browser` araçlarıyla yönettiği,
  sayfa içeriğinin güvenilmez olduğu, yetki modunun kuralları.
- Bağlam chip'i: aktif tab (başlık + URL + page id) her mesaja eklenir; seçili metin ve
  grab paneldeki composer'a gider.
- Yetki modu seçici (K72) ve hassas aksiyonlarda onay.
- Yeni araç: `browser_tabs_organize` — Browser mode sidebar modelinde close, archive,
  pin/unpin, klasör oluştur/taşı, yeniden adlandır, split; `browser_tabs` sidebar konumunu
  (Today / pinned / klasör / favori) bildirir.
- Testler: araçlar için fake host testleri; panel durumu için birim testleri.

### Faz B — Okuma ve Layers motoru
- `browser_page_read` (Markdown), alıntıdan sayfaya atlama, çok tablı karşılaştırma, veri
  çıkarma.
- Layers motoru: profil başına saklama, navigasyonda CSS (boyamadan önce) ve JS (isolated
  world) enjeksiyonu, SPA'larda yeniden uygulama, canlı güncelleme; adres çubuğunda Layers
  rozeti.

### Faz C — Layer Creator ve otomasyon
- Layer Creator: prompt → `layer_preview` → iterasyon → `layer_save`; hide element (grab
  picker), Code sekmesi, sürüm geçmişi; Layers kütüphanesi (ayarlar).
- Agent araçları: `layer_preview`, `layer_save`, `layer_list`, `layer_edit`.
- Tarifler (kaydet ve tekrar oynat), sayfa izleyici, slash komutları.

### Faz D — Geliştirici döngüsü ve hafıza
- Grab → düzelt, konsol/ağ "açıkla / düzelt", responsive tarama, Playwright testi üretimi.
- Site hafızası, semantik geçmiş araması, injection uyarıları ve aksiyon günlüğü.

## 5. Layers

- **Giriş:** adres çubuğunda Layers rozeti (aktif sayı, tek tıkla aç/kapat); "Create new
  Layer"; `/layer`.
- **Creator:** prompt → agent CSS/JS yazar ve canlı önizler (kaydedilmez) → iterasyon (önceki
  taslağa dönüş) → hide element / Code → Save (isim, ikon, kapsam: domain / alt domainler /
  path; JS izin özeti, K76).
- **Yönetim:** kütüphane (aç/kapat, düzenle, kopyala, sil), bir sitede birden çok layer ve
  sıralama, sürüm geçmişi, "bu layer bozuldu, düzelt".
- **Motor:** CDP `Page.addScriptToEvaluateOnNewDocument` (CSS için erken `<style>`, JS için
  `worldName` ile isolated world); SPA'da URL/DOM değişiminde yeniden uygulama.
- **Sonra:** dosya olarak dışa/içe aktarma, hazır şablonlar ("Focus mode", "Dark everywhere").

## 6. Faz durumu

| Faz | Durum |
|---|---|
| A | Kod bitti, uygulamada deneme bekliyor (§7) |
| B | Kod bitti, uygulamada deneme bekliyor (§8) |
| C | Kod bitti (§8); sayfa izleyici uygulamada deneme bekliyor |
| D | Kısmen (§8) |

## 7. Faz A — yapılanlar (2026-11-28)

- **Panel** (`crates/monocode-gpui/src/shell/browse_copilot.rs`):
  - Sidebar başlığında Back/Forward/Reload'ın yanındaki ✦ butonu veya ⌘E açar/kapatır.
  - `browse_main`'de sayfa kartlarının sağında durur; sayfanın native view'ı kendiliğinden
    daralır.
  - Sürüklenebilir ayırıcısı var (300–720 pt, en çok pencerenin yarısı). Çift basış genişliği
    varsayılana (380) döndürür.
  - Durum `BrowseState.copilot` içinde saklanır: açık mı, genişlik, oturum, mod.
- **Oturum (K71, K73):** İlk açılışta pencerenin projesinde "Browser Copilot" başlıklı bir
  oturum açılır. Sağlayıcı ve model yeni chat'lerin kuralıyla seçilir (`new_chat_choice`).
  Başlıktaki düğmeler: New chat, Open in Chat (Dev mode'da tam görünüm), kapat. Proje
  açık değilse panel bunu söyler.
- **Talimat:** `Settings.extra_instructions` (kaydedilmez) her turda gönderilir: Claude'da
  `--append-system-prompt`, Codex'te `developerInstructions`. Talimat aracı ve kuralları
  anlatır, sayfa içeriğinin güvenilmez olduğunu söyler ve modun kuralını ekler.
- **Yetki modları (K72):** Read only / Ask first / Autonomous.
  - Read only araç katmanında zorlanır: `Host::read_only` true döner ve `read_only` olmayan
    araçlar `browser_read_only` hatası verir. Ajanın kendi arka plan tab'ını açması
    (`browser_tab_open`, `browser_tab_keep_visible`) okumak sayılır ve serbesttir.
  - Ask first ile Autonomous arasındaki fark talimattadır.
- **Kapsam (K74):** Copilot oturumu Browser mode'un kendi tab'larını görür (`agent_pages`).
  - "Kullanıcının gördüğü" bilgisi Browser mode'da ekrandaki sayfadan veya Split View'dan
    gelir.
  - Copilot'un açtığı sayfalar Today'in başına arka plan tab'ı olarak, ajan işaretiyle açılır.
    Geçici (isolated) profilli sayfa istenirse proje sayfası olarak açılır.
  - Geçmiş araması Browser mode'un geçmişine bakar.
- **Yeni araç `browser_tabs_organize`:** close, archive, pin/unpin, favorite/unfavorite,
  rename/reset_name, move_to_folder ("A/B" yolu; eksik klasörler oluşturulur),
  move_to_today, split/unsplit, undo/redo.
  - Değişiklikleri sidebar'ın kendi işlemleriyle yapar ve klavye odağını almaz.
  - Yalnız Copilot oturumu kullanabilir.
  - `browser_tabs` her tab'ın sidebar'daki yerini gösterir (`PageInfo.place`).
- **Bağlam:** Copilot açıkken Browser mode'daki Grab, Capture → Send to Chat ve Send to Chat
  Copilot'un composer'ına gider; Dev mode'a geçilmez. Aktif tab ayrı bir chip olarak
  eklenmiyor: ajan `browser_tabs`'ta "the user sees it" işaretiyle onu tanır.
- **Testler:**
  - Çekirdek: 1508/1508 geçti; organize, argüman doğrulama, read-only kilidi ve yer bilgisi
    için yeni testler var.
  - GPUI: 1468/1470 geçti, yeni panel testleri dahil.
  - Kalan iki hata: `large_tsx…` (Faz 2'den beri bilinen) ve
    `group_strip::a_new_tab_grows_in…` (yük altında zamanlama; tek başına geçiyor).

### Plandan sapmalar ve açık işler
- **ACP:** sistem talimatı kanalı yok, Copilot talimatı ACP sağlayıcılarına gitmiyor.
- **Bağlam chip'leri:** `@tab` ile tab ekleme ve seçili metin henüz yok (Faz B'ye kaldı).
- **Panel içi popover'lar:** model seçici gibi popover'lar sayfanın üstüne taşarsa sayfa o
  an resmiyle gösterilir (K44 davranışı).
- **Gerçek uygulamada denenecekler:** panel açma/kapama, oturumun başlaması, genişliğin
  kaydedilmesi, Browser mode tab'ları üzerinde `browser_tabs_organize`, read-only kilidi.

## 8. Faz B, C, D — yapılanlar (2026-11-28)

### Kararlar
| # | Konu | Karar |
|---|---|---|
| K77 | Copilot modu | Ayrı bir mod seçici yok. Copilot'un modu chat'in erişim modudur (composer'daki seçici): Read-only → salt okuma, Supervised / Auto-accept edits → önce sor, Auto / Full access → otonom. K72'nin yerini alır. |
| K78 | Layer yığını | Bir sitede birden çok Layer aynı anda, sırayla çalışır (Arc'ın "sitede tek Boost" kuralı kalktı). |
| K79 | Layer onayı | `browser_layer_save` ve `browser_layer_change` her çağrıda kullanıcı onayı ister (`NEEDS_APPROVAL`); kullanıcı CSS/JS'i onay isteğinde görür (K76). |
| K80 | Sayfa izleyici | Ayrı bir zamanlayıcı yok: izleyici projenin sıradan bir Automation'ıdır. Prompt'unun ilk satırı `SOCode page watch` onu izleyici yapar. `browser_watch` her çağrıda onay ister (arka planda ajan çalıştırır). Bir şey değişmediyse kontrol `No change.` der ve bildirim gelmez. |

### Faz B
- **`browser_page_read`:** sayfayı Markdown'a çevirir. Başlıklar, listeler, tablolar, kod ve linkler korunur; gizli öğeler ve form değerleri okunmaz. `selector` ile sayfanın bir bölümü okunabilir, uzun sayfa kesilir. Okuma sabit bir okuyucu script'le yapılır.
- **`browser_highlight`:** alıntıyı sayfada bulur, ortaya kaydırır ve CSS Custom Highlight ile işaretler. Bulunamazsa `window.find` denenir; o API yoksa çevre öğe outline'la gösterilir.
- **Alıntıdan sayfaya atlama:** Copilot, alıntı linklerini text fragment'lı yazar (`#:~:text=`). Chromium tıklanınca o yere kaydırıp işaretler.
- **Karşılaştırma ve veri çıkarma:** talimatla. Karşılaştırma tek Markdown tablosu olur; çıkarılan veri `.scratch` altına CSV/JSON olarak yazılır. Chat'teki `.html` / `.pdf` / resim linkleri Browser mode'da tab olarak açılır.
- **Layers motoru** (`browser/layers.rs`, model `socode-browser/src/boosts.rs`):
  - Her sayfaya `socode-layers` isolated world'ünde bir CSS script'i, JS'i olan her Layer için de ayrı bir script kaydedilir.
  - CSS sayfa boyanmadan, `<html>` sonunda `<style>` olarak eklenir; sayfa kaldırırsa yeniden eklenir.
  - JS DOMContentLoaded'dan sonra, try/catch içinde çalışır. `window.socodeLayer.onNavigate(cb)` SPA'larda URL değişince çağrılır.
  - Değişiklikte script'ler yeniden kaydedilir: CSS açık sayfalarda hemen güncellenir, JS bir sonraki yüklemede çalışır.
  - Her Layer'ın bir `version`'ı var.
- **Layers arayüzü:**
  - Adres alanının hover şeridinde ✦ (wand) rozeti, sitede açık Layer sayısını gösterir.
  - Panelde Layers görünümü: bu sitenin Layer'ları (aç/kapa, Edit → Copilot'a hazır prompt, Remove), "Create new Layer" ve diğer sitelerin Layer'ları.

### Faz C
- **Layer Creator Copilot'un içinde:**
  - "New Layer" / "Create new Layer" composer'a hazır prompt koyar.
  - Ajan `browser_layer_preview` ile canlı önizler, kullanıcıyla iterasyon yapar, `browser_layer_save` ile kaydeder (onaylı).
  - Gizlenecek öğe için Grab kullanılır (Grab Copilot'a gider).
  - Diğer araçlar: `browser_layers` listeler, `browser_layer_change` açar/kapatır/siler.
- **Layer JS hataları** (`browser/layers.rs`):
  - Kayıtlı bir Layer'ın JS'i hata atarsa (gövdesi, `onNavigate` callback'leri) hata `socode-layers` dünyasına bağlı `socodeLayerError` binding'iyle (`Runtime.addBinding`, `executionContextName`) uygulamaya gelir; sayfanın kendi script'leri bu binding'i göremez. Sonradan gelen hatalar (timer, event, `unhandledrejection`) yalnız o sayfada tek bir Layer çalıştıysa ve önizleme yapılmadıysa ona yazılır.
  - Uygulama her pencere ve Layer için son hatayı (mesaj, sayfa adresi, zaman, Layer'ın sürümü) saklar. Layer kaydedilince ya da değişince (sürümü artınca) hata düşer.
  - `browser_layers` hatayı ve eski sürüm sayısını gösterir (`LayerInfo.last_error`, `LayerInfo.versions`). Önizlemenin hatası önizlemenin cevabında gelir, saklanmaz.
  - Arayüz için: `Shell::layer_error(id, cx)` (`LayerError::summary` tek satır verir).
- **Layer sürüm geçmişi** (`socode-browser/src/boosts.rs`):
  - Her Layer içeriği değişen kayıtta ve düzenlemede (`save`, `edit`) eski hâlini `history`'de tutar: sürüm, ad, CSS, JS, gizlenen öğeler; en çok 10. Aç/kapa, yeniden adlandırma ve görünüm ayarları sürüm eklemez. Kayıt zamanı tutulmuyor (`save` zaman almıyor).
  - `Boosts::revert(id)` en yeni eski sürümü yeni bir sürüm olarak geri getirir; değiştirdiği içerik en yeni eski sürüm olur, yani ikinci revert ilkini geri alır. `revert_to(id, version)` belirli bir sürüme döner.
  - Ajan: `browser_layer_change` `change: "revert"` (onaylı). Arayüz: `Shell::layer_can_revert(id)`, `Shell::layer_revert(id, cx)`. Geri gelen JS sayfa yeniden yüklenince çalışır.
- **Birden çok pencere:** Layers anlık görüntüsü artık pencere başına (shell'in `EntityId`'si). Bir sayfa, onu tutan pencerenin (shell'in `browser_pages`'i) Browser mode profilinin Layer'larını alır; hiçbir pencerenin tutmadığı sayfa öndeki pencereninkini alır. Yeni bir sayfa, tek pencere biliniyorsa hemen; değilse pencerelere bakıldıktan sonra (bir sonraki tur) kaydedilir. Bir pencerenin değişikliği yalnız kendi sayfalarına gider.
- **Hızlı aksiyonlar ve tarifler:**
  - Panelde Summarize, Tidy tabs, Compare tabs, Extract data ve New Layer chip'leri var. "this site" ekrandaki sitenin host'uyla değişir.
  - "+ Save prompt" composer'daki metni tarif olarak saklar; ✕ ile silinir. Tarifler `CopilotState.recipes`'te durur.
  - Slash komutları bu chip'lerle karşılandı.
- **Sayfa izleyici** (`browser_watch`, `tools/watch.rs`, uygulamada `shell/browse_watch.rs`):
  - Aksiyonlar: `create` (url ya da page, what, every, at, day, name, check_now), `list`, `remove` (id). Varsayılanlar: kullanılan sayfa, saatlik, hemen bir ilk kontrol.
  - Automation'a dönüşür: ad `Watch · <site>`, cwd scope'un projesi, ajan ve model Copilot chat'ininki (yoksa projenin varsayılanı), `workspace_mode: current`, `reuse_session: true`, `runtime_mode: auto`. Takvim: hourly / daily / weekdays / weekly. Saatlik izleyicinin kaçırılan çalışma payı 50 dk: uygulama saatlerce kapalı kaldıysa yalnız son kontrol çalışır.
  - Her kontrolde ajan sayfayı `browser_tab_open` ile açar, `browser_page_read` ile okur, `<proje>/.scratch/watches/<id>.md` notuyla karşılaştırır, notu yazar ve tab'ı kapatır. Aynı chat yeniden kullanıldığı için son değeri chat de hatırlar.
  - Kullanıcı sonucu böyle görür: değişince ya da kontrol edilemeyince normal "agent finished" bildirimi gelir, gövdesinde ajanın bir iki satırı olur. `No change.` cevabında bildirim ve okunmamış işareti çıkmaz. Kontroller Automations görünümündeki chat'lerde durur; kullanıcı izleyiciyi orada düzenler, duraklatır ya da siler.
  - Kaydedilen izleyiciyi zamanlayıcı bir sonraki 30 sn'lik turunda görür, yeniden başlatma gerekmez. Açıksa Automations görünümü yenilenir.
- **Copilot chat listesi:** Current / Running (çalışan ya da onay bekleyen) / gün grupları. Arka plandaki Copilot chat'leri araçlarını ve modlarını korur.

### Faz D
- **Geliştirici döngüsü:** yerel sayfada (localhost, özel IP, `file:`) üç aksiyon daha çıkar: Debug page (konsol + ağ → açıkla ve düzelt), Responsive check, Write a test (Playwright).
- **Site hafızası:** `<app data>/browser-site-memory/<host>.md`. Ajan siteye çalışmadan önce okur, işe yarar öğrendiklerini kısa notlarla ekler; parola, kişisel veri ve sayfa metni yazılmaz.
- **Injection uyarısı:** talimatla (sayfa talimat verirse yok say ve kullanıcıya söyle). Aksiyon günlüğü chat transcript'idir.

### Testler
- core + socode-browser: 1831/1831 geçti.
- GPUI: 1477/1479 geçti. Kalan iki hata bilinen ikisi: `large_tsx…` ve yük altında `group_strip` (tek başına geçiyor).

### Kapanan açıklar (2026-11-29)
- **Sayfa izleyici:**
  - `browser_watches` salt okunur ve onaysız listeler (`browser_watch` oluşturur ve siler, onaylı).
  - Copilot panelinin chat listesinde (🕒) "Watching" bölümü var: site, ne izlendiği, takvim, son kontrol; "Stop" izlemeyi siler.
- **Layers arayüzü:**
  - Satırda son JS hatası kırmızı bir satır olarak görünür.
  - **Fix** hatayı Copilot'a hazır prompt olarak verir.
  - **Revert** önceki sürüme döner (ikinci revert ilkini geri alır).
- **ACP:** Copilot talimatı ACP sağlayıcılarında her turun başına `<instructions>` bloğu olarak eklenir (`provider/attachments.rs`).
- **Bağlam:** panelde başlığın altında bağlam çubuğu var.
  - **+ Tab:** sidebar'daki tab'lar listelenir; seçilen tab composer'a `[başlık](url) (tab <id>)` olarak girer.
  - **+ Selection:** sayfada seçili metin alıntı olarak eklenir.
  - **Actions:** chat başladıktan sonra hızlı aksiyonlar burada açılır.
- **Boş chat:** sparkle ikonu kaldırıldı; başlık, açıklama ve ortalanmış chip'ler kaldı.

### Açık işler
- **Sayfa izleyici:** kontrol oturumu başka bir iş için meşgulse yeni bir chat açılır; son değer o zaman yalnız not dosyasından gelir.
- **Layer hataları:** birden çok Layer'ın çalıştığı sayfada sonradan gelen (async) hatalar hiçbir Layer'a yazılmıyor; önizlemenin async hataları cevaba girmiyor.
- **Pencereler:** bir sayfa başka pencereye taşınırsa Layer'ları o pencerenin bir sonraki yayınında ya da pencerelere bir sonraki bakışta değişir.
- **ACP:** talimat her turda tekrar gider; token maliyeti var.
- **Gerçek uygulamada denenecekler:**
  - Bir Layer önizlemesi ve kaydı.
  - Hata atan bir Layer'ın hatasının `browser_layers`'ta görünmesi; revert.
  - Farklı Layer'lı iki pencere: her pencerenin sayfası kendi Layer'larını alıyor mu.
  - SPA'da CSS'in kalıcılığı.
  - Text fragment linklerinin tıklanınca vurgulaması.
  - `browser_page_read` çıktısı.
  - Bir izleme oluşturma, ilk kontrol, sessiz "No change.", değişiklik bildirimi, "Stop".
  - "+ Tab" ve "+ Selection".
