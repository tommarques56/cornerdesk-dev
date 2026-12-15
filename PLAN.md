# CornerDesk — Plan complet du projet

> **CornerDesk** = moteur de recherche local « par le sens » : on décrit ce qu'on cherche en langage naturel
> (« un zèbre dans une vidéo », « la clause sur les animaux dans le bail ») et il retrouve les fichiers
> (images, PDF, documents, audio, vidéo, captures d'écran, code) grâce au modèle **EmbeddingGemma 2**
> (740 M paramètres, multimodal) exécuté via **llama.cpp** (macOS/Linux/Windows) — ou MLX (worker Python).
> Tout reste sur la machine. Index = un fichier SQLite : vecteurs fp16 (768 dims) + table FTS5 pour les
> mots exacts. La recherche fusionne similarité cosinus (z-scores) et rang FTS5.
>
> Licence MIT — auteur : ARahim3.

---

## 1. Architecture générale

```
vos dossiers ──► Crawler (règles de skip) ──► extracteurs (images, PDF, docs, audio, vidéo, code)
              ──► EmbeddingGemma 2 (llama.cpp, processus helper dédié) ──► IndexStore (SQLite :
                  vecteurs fp16 + FTS5 ; un 2e index pour le code)
vos mots     ──► le modèle (texte, ~250 Mo, chargé seulement pendant la recherche)
              ──► Searcher : cosinus normalisé en z-score + mots-clés FTS5, fusion de rangs
```

**Séparation mémoire** : l'app (Mac ou Tauri) reste légère ; l'extraction, l'indexation, la recherche et
le modèle vivent dans des processus enfants `cornerdesk` (`index-service`, `search-service`, `worker`,
`download-model`) qui parlent en JSON-lines et se terminent quand ils n'utiles plus
(`Watchdog`, `ParentWatch`).

**Deux implémentations parallèles** : le moteur est du Swift partagé sur tous les OS. La couche plateforme
se duplique : `Platform/Apple` (ImageIO, Vision, PDFKit, AVFoundation, Accelerate, Metal) vs
`Platform/Portable` (stb, miniz, PDFium, ffmpeg, SHA-256 et SIMD maison) pour Windows/Linux.
L'UI Mac est SwiftUI/AppKit ; l'UI Windows/Linux est un shell **Tauri** (Rust + HTML/JS) qui pilote les
mêmes helpers via JSON-lines.

---

## 2. Sources/CornerKit — le moteur partagé (sans UI)

### Fichiers racine

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **Model.swift** | Types du domaine : kinds de fichiers, segments, modalités, réglages, prompts | `FileKind` (screenshot/image/pdf/doc/audio/video/code), `SegmentKind` (name, image, ocr, page, pageImage, chunk, audio, frame, lines, cells), `Modality`, `IndexOptions` (+ `fingerprint` : un index ne mélange jamais deux réglages), `Prompts` (query, codeQuery, document), `CodeQuery` (préfixe « code: ») |
| **Crawler.swift** | Parcourt récursivement les dossiers choisis, applique les règles de skip, suit les repos git | `Candidate`, `CrawlReport` (compteurs de skips par raison), `CrawlProgress`, `Crawler.crawl(_:)`, `visit(_:)`, `isInProject(_:)`, `GitRepos`/`GitFiles` |
| **Rules.swift** | Règles de ce qui est indexé/ignoré (node_modules, datasets, clés, caches…) | `Classification` (index/skip/ignore), constantes (`skippedFolderNames`, `projectMarkers`, `docExtensions`…), `classifyCode(_:)`, `isSecret(_:)`, `isScreenshot(_:)`, `isWalked(_:)`, `datasetFolders(_:)` |
| **Indexer.swift** | Orchestrateur central : sync crawl→diff→extraction→embedding ; l'extraction tourne un lot d'avance sur un 2e thread | `Indexer.sync(_:)` → `SyncSummary`, `run(limit:only:)`, `finishLongFiles(...)` (2e passe pour les longs PDF/docs), `prepare(_:)`/`commit(_:)`, helpers par type (images/pdf/doc/code/audio/video), `measure(_:)`, `Job`/`Prepared`/`Outcome` |
| **IndexStore.swift** | Le store SQLite sur disque : fichiers, segments, vecteurs fp16, FTS5 | `IndexStore` (schéma v5 + migrations), CRUD fichiers (`insert`, `requeue`, `move`, `delete`, `prune`), files d'attente (`pending`, `unfinished`), `finish(_:)`, `addSegment(...)`, `counts()`, tokenizer FTS5 unicode61 (catégories L*/N*/M* : bengali/arabe), `keywordText` |
| **Database.swift** | Wrapper fin mono-thread de SQLite avec WAL, mmap 1 Go, transactions par savepoints | `Database` (`execute`, `query`, `run`, `transaction`), `SQLValue`, `Statement` (bind/step, `copyBlob` perf) |
| **Searcher.swift** | Recherche hybride : cosinus (z-scores par requête, seuil `zGate`) fusionné avec le rang FTS5 ; gère l'index de code | `SearchHit`, `search(_:queryVector:kinds:limit:…)`, `meaning(_:)`/`modalityMeans(_:)`, `score(_:)`, `ftsQuery(_:)`, `kindHints`, `isLookup`/`codePlace` (recherche d'identificateurs) |
| **SearchText.swift** | Normalisation pour la recherche par mots (accents, arabe, bengali…) | `normalized(_:)` (NFKC, tatweel/harakat…), `inflects(_:)` (matching par préfixe), `matches(of:in:)`, `snippet(_:)`, `Landmark`/`find(page:texts:words:)`, `PageTextProblem.check(_:)` |
| **CodeExtractor.swift** | Découpe code/docs/notebooks en « stretches » de lignes avec position (ouvrir au bon endroit) | `CodeExtractor.Piece`/`.File`, `read(_:)`, `check(_:)` (rejette générés/clés), `lines(_:size:)`, `notebookCells(_:)`, `place(of:)`, `language(of:)`, `CodeLookup` (`identifier`, `definition(of:in:)`, `definitionStrength`) |
| **Extractors.swift** | Définitions plateforme-neutres des extracteurs + logique commune docs | `ExtractError`, `ImageExtractor.Prepared`, `OCR` (placeholder), `PDFExtractor.Page`, `DocExtractor.text(of:)`, `plainText(fromHTML:)`, `chunks(_:size:overlap:limit:)` (~1800 car. avec chevauchement), `excerpt(_:)` |
| **MediaExtractors.swift** | Ponts média partagés | `runBlocking(_:)`, `MediaPiece`, `AudioExtractor` (16 kHz, `rms`, `writeWAV`), `VideoExtractor`/`MediaInfo` (placeholders) |
| **OfficeText.swift** | Texte des xlsx/pptx/ods/odp en lisant le XML des zips | `text(of:type:)`, `workbook`/`sharedStrings`/`worksheet` (xlsx), `presentation`/`drawingText` (pptx), `spreadsheet`/`slides` (ods/odp), `XMLScanner`, `Output` (plafond 10 M car.) |
| **PreviewImages.swift** | Images d'aperçu pour l'UI (page PDF, frame vidéo, HEIC/RAW→JPEG) | `PreviewImages.make(_:of:at:pixels:in:)`, `Kind` (pdf/video/image) |
| **Estimator.swift** | Estime le temps du 1er indexage avec les seules métadonnées | `Costs` (coûts fixes mesurés sur M4 Pro par unité), `CodeIndexSize`, `Estimate`, `Estimator.estimate(_:options:costs:)` |
| **MeasuredCosts.swift** | Coûts mesurés sur la machine courante (costs.json), remplacent les fixes dès assez de mesures | `MeasuredCosts` (`add`, `costs`, `pace`), `Tally`, `Speed` (comparaison au M4 Pro, seuils `enough`) |
| **FolderSelection.swift** | Modèle des dossiers choisis/skippés (un dossier choisi est cherché même dans un skippé) | `FolderSelection` (`isSearched`, `reaches`, `searchedAs`, `folders`, `mark`, `setFolder/setSubfolder/unskip`), `Mark` (état case à cocher) |
| **IndexHours.swift** | Plage horaire d'indexation autorisée (peut traverser minuit) | `IndexHours.contains(_:)`, `nextChange(after:)`, `.night` (01:00–07:00) |
| **ModelFiles.swift** | Contrat des fichiers modèle EmbeddingGemma 2 (GGUF Q8_0) : noms, tailles, SHA-256, URLs HF | `ModelFiles.text` (310 Mo) / `.media` (555 Mo), `all`, `installed`, `huggingFaceSnapshot`, `missing(in:)`, `sha256(of:)` |
| **FileFetcher.swift** | Téléchargement reprenable (HTTP Range, `.partial`), redirections CDN HF | `FileFetcher` (`start`, `cancel`, callbacks progress/waiting/done), `Outcome`, `size(of:)` |
| **Worker.swift** | Protocole de l'embedder + implémentation « processus externe » (JSON-lines) | `WorkerInfo` (fingerprint), `Embedder` (protocole : embedTexts/embedImages/embedAudio/close), `WorkerConfig`, `EmbeddingWorker`, `Embedding`, `WorkerError` |

### Platform/Apple — macOS (frameworks système)

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **Portable.swift** (racine Platform) | Socle commun : `FileInfo`, écriture atomique, chemins de données par OS | `FileInfo`, `autoreleasepool`, `Data.writeReplacing(_:)`, `AppPaths.applicationSupport`/`defaultIndex` |
| **Extractors+Apple.swift** | Extracteurs via ImageIO, Vision, PDFKit, textsystem Cocoa | `ImageExtractor.prepare` (HEIC/RAW/WebP, SVG via AppKit), `OCR.text(in:)` (Vision), `PDFExtractor.pages(of:…)` (texte ou rendu image si scan), `DocExtractor.richText(of:type:)` |
| **Files+Apple.swift** | Classification/macOS via UTType, xattr capture d'écran, iCloud, Spotlight | `Rules.classify` (gère .ts TypeScript vs MPEG), `hasScreenshotMarker` (kMDItemIsScreenCapture), `FileSystem` (`info`, `pages`/`duration` via Spotlight) |
| **Math+Apple.swift** | Algèbre vectorielle via Accelerate | `Vectors.floats(fromHalf:…)`, `Vectors.scores(of:…)` (produit matriciel vDSP) |
| **Media+Apple.swift** | Audio/vidéo via AVFoundation | `AudioExtractor.windows(of:…)` (16 kHz mono, saute le silence), `VideoExtractor.keyframes(of:…)` (1 image/plan), `frame(at:)`, `averageHash`, `MediaInfo.duration` |
| **Speed+Apple.swift** | Test de vitesse sans modèle (Metal + Vision) vs M4 Pro | `Speed.baseline`, `measure()`, `matrixSeconds()` (MPS 2048²), `ocrSeconds()`, `sampleScreen()` |
| **Zip+Apple.swift** | Lecture zip (pour OfficeText) : central directory à la main, deflate via Compression | `ZipArchive` (`data(_:)`, zip64/chiffré exclus) |

### Platform/Portable — Windows/Linux (libs embarquées)

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **Files+Portable.swift** | Classification/système de fichiers par extensions + POSIX | sets `imageExtensions`/`codeExtensions`…, `Rules.classify`, `FileSystem` (`info`, `walk`, `program`/`executable` pour ffmpeg), `DirectoryWalk` |
| **Images+Portable.swift** | Images sans ImageIO : stb_image (decode/resize/write), le reste via ffmpeg | `ImageExtractor.prepare`, `decodeWithFFmpeg` (HEIC/WebP/TIFF/AVIF), `RGBImage` (`load`, `oriented`, `resized`, `write`, `averageHash`) ; OCR → "" |
| **Docs+Portable.swift** | docx/odt via miniz + XML, rtf strippé | `DocExtractor.richText(of:type:)`, `asHTML(_:)`, `Zip.entry` (CMiniz), `RTF.text(_:)` |
| **PDF+Portable.swift** | PDF via PDFium (Chromium), non thread-safe → sous lock | `PDFium.withDocument`, `text(of:)`, `render(_:)`, `PDFExtractor.pages(of:…)` |
| **Media+Portable.swift** | Audio/vidéo via ffmpeg/ffprobe ($CORNERDESK_FFMPEG, PATH) | `FFmpeg.find/run/output`, `MediaInfo.duration`, `AudioExtractor.windows`, `VideoExtractor.keyframes/frame` |
| **EXIF.swift** | Lecteur EXIF minimal (JPEG/TIFF/WebP/HEIF) | `EXIF.read(_:)` → orientation, dateTimeOriginal, tiled |
| **FileReader.swift** | Lecture fichier→mémoire par blocs pour les libs C (noms non-ASCII Windows) | `FileReader` (`read`, `opaque`/`from` pour callbacks C) |
| **Math+Portable.swift** | Vectoriel sans Accelerate : boucles SIMD8 | `Vectors.floats/scores` |
| **SHA256.swift** | SHA-256 (FIPS 180-4) maison, API comme CryptoKit | `SHA256` (`update`, `finalize`, `hash`) |
| **Speed+Portable.swift** | Stubs du test de vitesse (retombe sur les coûts fixes) | `measure()`, `compared` → vitesse 1 |

### LlamaRuntime — le modèle sur llama.cpp

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **LlamaEmbedder.swift** | EmbeddingGemma 2 in-process dans llama.cpp (Metal) : encodeurs image/audio (mtmd) + modèle texte, sortie mean-pooled L2-normalisée ; validé contre mlx-vlm (cosinus ≥ 0,999) | `LlamaEmbedder` (implémente `Embedder`), `vectorVersion`, `modelInfo`, `budgets` [70…1120], `embedMedia`, `load`, `tokenize`, `loadBackends` (Metal/CPU), `LlamaError`, `LlamaLog` |
| **ImageSizing.swift** | Redimensionnement conforme au process de référence (Pillow/transformers) | `targetSize(height:width:budget:)`, `resizeBicubic(_:…)` (fixpoint 22 bits, port de mtmd) |
| **LlamaModels.swift** | Localisation des GGUF ($CORNERDESK_MODELS, Application Support, cache HF) | `text`/`media`, `locate()`, `complete` |

### C interfaces (Sources/CLlama*, CLlamaShared, CLlamaWindows, CPDFium)
Maps de modules pour lier llama.cpp (statique avec Metal sur macOS, partagé avec Vulkan/CUDA ailleurs) et PDFium.

---

## 3. Sources/cornerdesk — CLI + helpers processus

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **main.swift** | Point d'entrée CLI : routage des sous-commandes | `estimate`, `index`, `search`, `status`, `speed`, `modelSpeed`, `evaluate`, `indexService`, `workerService`, `searchService`, `downloadModel` ; parsing `Arguments` ; helpers d'affichage |
| **IndexService.swift** | `index-service` : helper d'indexation de l'app (extraction + index + code + longs fichiers) ; boucle sync → nouveaux → backfill → code → fin ; worker gardé au chaud puis sortie | `IndexService`, `Part`, `SharedEmbedder`, `emit(_:)` |
| **SearchService.swift** | `search-service` : moteur de recherche en processus pour les shells Tauri ; index + encodeur au chaud ; encodeur éteint après inactivité | `SearchService`, opcodes (search, embed_ahead, text, render, reload, summaries, folders, prewarm, status, quit), `hitFields(_:)` |
| **WorkerService.swift** | `worker` : encodeur de requêtes in-process (protocole identique au worker Python), mémoire rendue à la sortie | `workerService(_:)` |
| **DownloadModel.swift** | `download-model` : copie cache HF ou téléchargement reprenable, vérifié taille + SHA-256, événements JSON | `downloadModel(_:)`, `fetch(_:into:before:)` |
| **Watchdog.swift** | Tue le helper d'indexation si lire un fichier dérape (mémoire/durée) ; l'app relance un helper propre | `Watchdog` (4–8 Go, 15 min), `StoppedFile` |
| **ParentWatch.swift** | Les helpers meurent avec l'app parente (quit/crash) | `ParentWatch.start()` |
| **ModelSpeed.swift** | `speed --model` : vitesse modèle vs M4 Pro (texte/image/son), stockée dans costs.json | `ModelSpeed`, `baseline`, `Times`, `Measurement` |
| **SystemLoad.swift** | Charge CPU des autres programmes pour que le test de vitesse attende le calme | `SystemLoad.sample()`, `Sample` |

---

## 4. Sources/CornerDeskApp — l'app macOS (barre de menus)

| Fichier | Rôle | Éléments principaux |
|---|---|---|
| **App.swift** | `@main` : NSApplication mode accessory, instance unique, lance AppController | `AppDelegate`, `Launch`, `bringAppToFront()` |
| **AppController.swift** | Chef d'orchestre : moteur, téléchargement modèle, raccourci, panneau, fenêtres, menu, login item | `AppController` |
| **AppModel.swift** | État partagé (@Observable) : statut moteur, réglages, raccourci, updates | `AppModel`, `statusLine` |
| **AppSettings.swift** | Réglages persistés (UserDefaults) : dossiers, exclusions, raccourci, horaires, code… | `AppSettings` |
| **AppLog.swift** | Journal horodaté app.log + stderr | `AppLog`, `log(_:)` |
| **Engine.swift** | Cœur côté app : pilote les helpers d'indexation, l'encodeur de requêtes, la recherche hybride, debounce FSEvents, pause/reprise | `EngineStatus`, `Engine`, `QueryVector`, `QueryVectorCache`, `RootSummary` |
| **SearchPanel.swift** | Le panneau Spotlight-like du raccourci : mots-clés immédiats puis hybride après pause ; preview à droite | `SearchPhase`, `SearchPanelController`, `SearchPanelWindow` |
| **SearchPanelView.swift** | Vue SwiftUI du panneau : champ, liste groupée, preview, drag & drop | `SearchPanelView`, `ResultList`, `PanelRow`, `WeakerRow`, `SearchField`, `FileDragView` |
| **SearchWindow.swift** | Fenêtre de recherche « grande » : filtres par type, grille de vignettes, preview détaillée | `SearchWindowController`, `QuickLookWindow`, `SearchModel`, `SearchWindowView`, `KindFilters`, `ResultsGrid`, `SearchHome` |
| **Results.swift** | Représentation UI d'un résultat : extrait surligné, lieu (« p. 3 », « 0:06 »), groupement | `ResultRow`, `ResultGroup`/`ResultSet`, `ResultGroupKind` |
| **Previews.swift** | Grandes images d'aperçu (image, frame vidéo, page PDF surlignée), cache NSCache | `Previews`, `PreviewPane`, `WhyItMatched`, `Passage`, `CodeLines` |
| **Moments.swift** | Ouvrir un résultat à sa page/instant (QuickTime, IINA, Preview…) ; lecture depuis le moment | `Opener`, `QuickLookMoment`, `PreviewPlayback`, `PlayerView` |
| **Thumbnails.swift** | Vignettes via Quick Look, chargées à la demande | `Thumbnails` |
| **Onboarding.swift** | Premier lancement en 4-5 étapes (dossiers, code, raccourci) ; téléchargement du modèle dès « Get Started » | `OnboardingController`, `OnboardingState`, vues d'étapes |
| **SettingsWindow.swift** | Réglages style macOS : General / Folders / Code / Storage | `SettingsTab`, `SettingsWindowController`, `SettingsState`, vues par onglet |
| **AddFolders.swift** | Feuille « Add Folders… » avec suggestions + estimations | `AddFoldersController`, `AddFoldersView` |
| **FolderChoices.swift** | Liste de dossiers partagée onboarding/réglages, application atomique | `FolderChoices` (@Observable), `FolderList`, `FolderRow` |
| **FolderWatcher.swift** | FSEvents par fichier sur les dossiers choisis, signale par lots | `FolderWatcher`, `Change` |
| **Hotkey.swift** | Raccourci global ⇧⌘Space : Carbon + centre de raccourcis | `KeyCombo`, `HotkeyCenter`, `GlobalHotkey` |
| **ModelDownload.swift** | Téléchargement ~865 Mo : reprise, SHA-256, retries, exclus de Time Machine | `ModelDownload`, `Phase` |
| **StatusMenu.swift** | Icône menu bar avec remplissage progressif, menu statut/pause | `StatusIcon`, `StatusMenuController`, `MenuStatusView` |
| **Updates.swift** | Mises à jour Sparkle : appcast quotidien, EdDSA, rappels doux | `Updates` |
| **Estimates.swift** | Estimation du 1er passage via `cornerdesk estimate --json` | `FolderEstimate`, `Estimates` |
| **CodeEditors.swift** | Éditeurs où ouvrir le code à la ligne (Zed, VS Code, JetBrains…) | `CodeEditor`, `Method`, `CodeEditor.known` |
| **CodeFolders.swift** | Dossiers de code suggérés (~/Developer, ~/Projects…) | `CodeFolders.candidates(searched:)` |
| **IndexSchedule.swift** | « Indexer à certaines heures » piloté par événements (réveil, horloge, fuseau) | `IndexSchedule.waitsUntil` |
| **PowerPolicy.swift** | Backfill seulement si Mac frais, non en économie d'énergie | `PowerPolicy.blocker` |
| **Components.swift** | Petits composants SwiftUI + couleurs de marque | `Brand`, `Keycaps`, `PlaceBadge`, `MomentBar`, `KindCounts`, `ShortcutRecorder` |
| **DebugHooks.swift** | Enorme fichier d'arguments `-debug*` pour tester sans clics (snapshots, onboarding auto…) | `DebugHooks`, `drivesUI`, `run(_:)` |
| **Snapshot.swift** | Dessine une fenêtre en PNG sans serveur graphique (tests snapshot) | `Snapshot.write(_:to:)` |

---

## 5. shell/ — Windows & Linux (Tauri)

### src-tauri/src (Rust)

| Fichier | Rôle | Fonctions clés |
|---|---|---|
| **main.rs** | Point d'entrée : tray, hotkey, panneau, fenêtre, setup/settings ; pilote les helpers `cornerdesk` en JSON-lines | ~50 commandes `#[tauri::command]` (`ask`, `estimate`, `pick_folders`, `open_path`, `open_code`, `set_hotkey`, `index_now`, `check_for_updates`…) ; `main()`, `setup()`, `toggle_panel()`, `make_tray()` |
| **helper.rs** | Cycle de vie des helpers (search/index/download-model) : spawn, JSON-lines, arrêt propre | `SearchService::ask/stop`, `IndexService::run/sync_code/stop`, `ModelDownload::run` |
| **settings.rs** | Persistance JSON des réglages (%APPDATA% / ~/.config) | `load()`, `save()` |
| **options.rs** | Args de lancement (`--roots`, `--hotkey`) | `from_args()`, `index_folder()`, `default_helper()` |
| **hotkey.rs** | Raccourci global : grab natif Windows/X11 ; Wayland → GNOME custom shortcut / KDE KGlobalAccel | `bind()`, `listen()` (zbus), `to_gnome()`, `to_qt()` |
| **status.rs** | Événements helper → ligne de statut, progression, badge, avertissements | `apply()`, `line()`, `badge()`, `progress()`, `snapshot()` |
| **watcher.rs** | Surveillance des dossiers (ReadDirectoryChangesW/inotify), debounce 2 s (1 min pour le code) | `start()`, `walked()`, `hidden()` |
| **updates.rs** | Mises à jour in-app : feed quotidien, signature EdDSA, installation | `check()`, `offer()`, `install()` |
| **launch.rs** | Lancer des apps externes hors environnement AppImage ; ouvrir/révéler un fichier | `outside()`, `open()`, `reveal()` |
| **code.rs** | Dossiers de code suggérés (équivalent de CodeFolders.swift) | `candidates()`, `holds_code()` |
| **editors.rs** | Détection d'éditeurs sur PATH, ouverture à la ligne | `installed()`, `open()`, `find()` |
| **moments.rs** | Ouvrir à une page PDF / instant audio-vidéo (Edge, VLC, mpv…) | `open_at()`, `arguments()` |
| **clipboard.rs** | Copier un fichier comme fichier (CF_HDROP / freedesktop) + chemin texte | `copy_file()` |
| **tray_icon.rs** | Icône tray dessinée : progression, pause, point de mise à jour | `Look::new/image()`, `picture()` |
| **hours.rs** | Fenêtre horaire d'indexation, horloge toutes les 30 s | `Hours::contains()`, `clock()` |
| **wayland.rs** | Panneau Wayland : fenêtre transparente plein écran, clics traversants | `active()`, `track()`, `set_area()` |
| **build.rs** | Script de build Cargo (ressources) | — |

Config : `tauri.conf.json` + variantes par OS ; `capabilities/default.json` (permissions) ;
`windows/hooks.nsh` (macro installateur NSIS) ; `tests/composition.test.cjs` (test de composition IME).

### ui/ (HTML/JS)

| Fichier | Rôle |
|---|---|
| **index.html + panel.js + panel.css** | Panneau de recherche flottant : mots-clés immédiats, sémantique après 120 ms de pause ; repli des résultats faibles |
| **window.html + window.js + window.css** | Fenêtre complète : filtres par type, grille de vignettes, volet d'aperçu « pourquoi ce match », page d'accueil avec exemples |
| **results.js** | Rendu commun panneau + fenêtre : position (« p. 3 », « 0:06 »), raison du match, vignettes |
| **settings.html + settings.js + settings.css** | Réglages par onglets : Général, Folders, Code, Storage |
| **setup.html + setup.js + setup.css** | Onboarding : dossiers avec estimation (`cornerdesk estimate`), téléchargement du modèle, progression ; mode `?code` |
| **shortcut.js** | Enregistrement d'un nouveau raccourci (libère l'actuel pendant l'enregistrement) |

---

## 6. worker/ — worker Python (embeddings sur Apple Silicon)

| Fichier | Rôle |
|---|---|
| **cornerdesk_worker.py** | EmbeddingGemma 2 via MLX (mlx-vlm), un processus par session. Protocole JSON-lines stdin/stdout (op `info`, `text`, `image`, `audio`, `quit`), vecteurs base64 float32, dim 768. `class Embedder` (`text`, `media`, `_media_batch`, `_vectors`), `resolve_model()`, `mlx_vlm_source()`, `main()` |
| **pyproject.toml / uv.lock** | Dépendances Python épinglées (uv) |

---

## 7. scripts/ — build, release, testbed

| Script | Rôle |
|---|---|
| **build-llama.sh** | Compile llama.cpp (tag épinglé + patch no-logits) → Vendor/llama |
| **build-ffmpeg.sh** | ffmpeg/ffprobe statique minimal (LGPL) → Vendor/ffmpeg |
| **fetch-vendor.sh** | Télécharge les libs C épinglées : SQLite+FTS5, stb, miniz, PDFium → Vendor/ |
| **package-linux.sh** | .deb + AppImage |
| **package-windows.sh** | Installeur NSIS Windows |
| **release.sh** | Release macOS : signature Developer ID, notarisation, DMG |
| **check-linux-package.sh / check-windows-package.sh** | Tests de bout en bout des paquets installés |
| **dev-run.sh** | Lance l'app de dev sur un testbed isolé (.dev/) |
| **make-testbed.sh** | Construit le dossier de test (fichiers réels clonés, médias synthétiques, pièges, repos code) |
| **appcast.py** | Ajoute une release au feed Sparkle (signature EdDSA) |
| **notices.py** | Génère les notices de licences des paquets |
| **update-feed.py** | Écrit les feeds de mise à jour Windows/Linux (updates/*.json) |
| **vendor-checksums.json** | Checksums des libs vendor |
| **testbed/make_code.py** | 4 repos git de test avec pièges à exclure |
| **testbed/make_docs.swift / make_lang.swift(.sh) / make_long.swift / make_media.sh / make_screenshots.swift / make_test_pictures.swift / make_reference_inputs.py / sample_real.py** | Génération des fichiers de test : documents, bengali/arabe, longs fichiers, médias, captures UI, images d'unit tests, inputs de référence, échantillons de fichiers réels |

---

## 8. Tests

| Dossier | Contenu |
|---|---|
| **Tests/CornerKitTests/** | Tests unitaires du moteur : Crawler (+progression, gros fichiers), Rules, SearchText, IndexStore, IndexHours, Code, Image, Office, PDF metadata, PortableDocs, Video, LongFiles, MeasuredCosts, FolderSelection + `FakeEmbedder` (embedder factice) + images/vidéos de test |
| **Tests/LlamaRuntimeTests/** | `ReferenceVectorTests` : vérifie chaque mise à jour de llama.cpp contre des vecteurs de référence stockés (garantit l'invariance de l'index) ; `ImageSizingTests` ; Reference/ = inputs + vectors.json figés |
| **evals/** | Queries de mesure du ranking : `code.json`, `multilingual.json`, `synthetic.json` (lancées par `cornerdesk eval`) |
| **shell/tests/composition.test.cjs** | Test composition IME du shell Tauri |

---

## 9. website/ — cornerdesk.app

| Élément | Rôle |
|---|---|
| **build.py** | Générateur de site statique : markdown-it-py + Jinja2, contenu TOML → dist/ |
| **templates/** | home, docs, changelog, download, donate, 404 + base.html |
| **content/docs/*.md** | Documentation (installation par OS, how-it-works, indexing, code-search, privacy, FAQ…) |
| **content/faq.toml, troubleshooting.toml** | Contenu FAQ/dépannage |
| **tools/space.py** | Génère la carte de sens 2-D de la page d'accueil à partir des vrais vecteurs EmbeddingGemma des fichiers de démo (UMAP) |
| **static/** | CSS, fonts, images de démo, vidéo de démo |

---

## 10. Resources/, racine, CI

| Élément | Rôle |
|---|---|
| **Resources/** | Info.plist, icônes (SVG/PNG/icns), entitlements, Acknowledgements |
| **build.sh** | Construit build.noindex/CornerDesk.app signé hardened runtime (macOS) |
| **appcast.xml** | Feed de mises à jour Sparkle |
| **updates/*.json** | Feeds de mise à jour Windows/Linux |
| **Package.swift** | Manifest Swift : choix par plateforme (llama.cpp statique+Metal sur macOS, partagé+Vulkan/CUDA ailleurs ; CSQLite/CStb/CMiniz/CPDFium pour le portable ; app macOS seulement) |
| **Package.resolved** | Dépendances épinglées (Sparkle 2.10.0) |
| **.github/workflows/** | `ci.yml` (build+tests), `packages.yml` (paquets Win/Linux, toutes les étapes), `homebrew.yml` (cask), `website.yml` (déploiement du site) |
| **docs/** | logo.png, demo.gif |

---

## 11. Récapitulatif du flux de données

1. **Onboarding** : choix des dossiers (avec estimation du temps) → téléchargement du modèle (865 Mo, vérifié SHA-256) → 1er indexage.
2. **Indexation** : Crawler (règles de skip : clés, caches, node_modules, datasets, cloud-only…) → extracteurs → EmbeddingGemma 2 (processus helper) → IndexStore (SQLite : vecteurs + FTS5). Nouvelle file = indexée quelques secondes après son arrivée (watcher FSEvents / inotify).
3. **Recherche** : la requête est embeddée (~ms) → `Searcher` fusionne cosinus (z-scores, seuil « rien trouvé » honnête) et mots-clés exacts FTS5 → résultats avec lieu exact (page, seconde, ligne de code).
4. **Ouverture** : le résultat s'ouvre à sa page/instant/ligne dans l'app par défaut (Preview, QuickTime, VLC, éditeur de code…).
5. **Mises à jour** : modèle versionné → fingerprint de l'index ; un changement de vecteurs invalide l'index ; test de référence à chaque mise à jour de llama.cpp.