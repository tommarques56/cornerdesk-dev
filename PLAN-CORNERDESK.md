# CornerDesk — Plan de transformation de CornerDesk

> Objectif : transformer CornerDesk en **CornerDesk**, une app qui (1) porte une nouvelle marque, (2) a sa
> propre charte graphique, (3) connecte les clouds/emails/Notion via **Composio**, et (4) permet de
> chercher depuis n'importe quel appareil grâce à un compte (**Supabase**, local en dev).
> Choix actés : **cloud assumé** (les contenus indexés sont synchronisés vers Supabase) — nouvelle
> promesse de confidentialité à écrire.

---

## 0. Vue d'ensemble de l'architecture cible

```
┌────────────────────────── App CornerDesk (Mac / Win / Linux) ──────────────────────────┐
│  UI (SwiftUI / Tauri)                                                                  │
│    │                                                                                   │
│  Moteur local inchangé (ex-CornerKit) : Crawler → extracteurs → EmbeddingGemma → SQLite │
│    │                                        (vecteurs fp16 + FTS5)                     │
│  NOUVEAU : CloudSync ── pousse les segments/vecteurs ──►  Auth (compte)                │
│  NOUVEAU : Connectors (Composio) : Gmail, Notion, Drive… → texte extrait LOCALEMENT    │
│                   → même embedder → mêmes segments → même index local                  │
└───────────────────────────────────────┬────────────────────────────────────────────────┘
                                        │ HTTPS (JSON-lines sur REST)
┌───────────────────────────── Supabase ┴────────────────────────────────────────────────┐
│  Auth (email + OAuth)   Postgres + pgvector (vecteurs 768)   RLS par compte            │
│  Edge Functions : search hybride (cosinus + full-text), sync, gestion des appareils     │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

**Principe directeur** : on ne réécrit pas le moteur. Les sources Composio sont traitées comme des
« fichiers » supplémentaires : leur texte est extrait côté app, embeddé par le modèle local, stocké
dans le même index SQLite, puis synchronisé. La recherche distante rejoue exactement la logique de
`Searcher` côté Postgres (pgvector + full-text). Le hors-ligne continue de marcher : l'index local
reste la source de vérité de l'appareil.

---

## 1. Renommer l'app « CornerDesk »

### 1.1 État des lieux (mesuré)

| Marqueur | Occurrences | Où |
|---|---|---|
| `cornerdesk` / `CornerDesk` | ~1 000 | Tout le repo (code, docs, site, scripts) |
| `cornerdesk` (nom du paquet .deb) | 10 | scripts Linux, CI, docs |
| `com.cornerdesk.app` (bundle ID) | 20 | Info.plist, entitlements, Tauri, prefs macOS, autostart |
| `ARahim3` (référents GitHub/URL) | 48 | README, site, liens de release |

Fichiers les plus touchés : `shell/src-tauri/src/main.rs` (67), `README.md` (49),
`Sources/cornerdesk/main.swift` (31), `website/site.toml` (30), `shell/src-tauri/src/updates.rs` (25),
`hotkey.rs` (23), `Engine.swift` (16), `Onboarding.swift` (15)…

### 1.2 Décisions de nommage à figer avant de coder

| Élément | Actuel | Proposed |
|---|---|---|
| Nom produit / affiché | CornerDesk | **CornerDesk** |
| Bundle ID macOS | `com.cornerdesk.app` | `<ton-domaine>.CornerDesk` (à définir : ex. `dev.cornerdesk.app`) |
| Binaire CLI + helpers | `cornerdesk` | `cornerdesk` |
| Cibles Swift | `CornerKit`, `CornerDeskApp`, `cornerdesk`, `LlamaRuntime` | `CornerKit`, `CornerDeskApp`, `cornerdesk` (LlamaRuntime inchangé) |
| Paquet Debian / AppImage | `cornerdesk`, `CornerDesk_x.y.z` | `cornerdesk`, `CornerDesk_x.y.z` |
| Installeur Windows | `CornerDesk_x.y.z_x64-setup.exe` | `CornerDesk_x.y.z_x64-setup.exe` |
| Dossiers de données | `~/Library/Application Support/CornerDesk`, `~/.local/share/cornerdesk`, `%APPDATA%\CornerDesk` | `…\CornerDesk` (avec **migration** à la première lancement, voir 1.4) |
| Feeds de mise à jour | `appcast.xml`, `updates/<os>-<arch>.json` | idem, nouveaux canaux (produit distinct) |
| Site | cornerdesk.app | `cornerdesk.<domaine>` |
| Variables d'env | `$CORNERDESK_MODELS`, `$CORNERDESK_FFMPEG`, `$CORNERDESK_FFMPEG` | `$CORNERDESK_MODELS`, `$CORNERDESK_FFMPEG` |

⚠️ Le binaire `cornerdesk` est nommé comme ça **volontairement** (Package.swift : le produit Swift
s'appelle `cornerdesk`, pas `CornerDesk`, pour éviter la collision sur disque insensible à la casse).
Garder la règle : produit = `cornerdesk` en minuscules.

### 1.3 Check-list fichier par fichier

**Swift — moteur**
- `Package.swift` : produits/cibles `cornerdesk`→`cornerdesk`, `CornerKit`→`CornerKit`, `CornerDeskApp`→`CornerDeskApp` ; renommer les dossiers `Sources/cornerdesk`→`Sources/cornerdesk`, `Sources/CornerKit`→`Sources/CornerKit`, `Sources/CornerDeskApp`→`Sources/CornerDeskApp`, `Tests/CornerKitTests`→`Tests/CornerKitTests`.
- `Sources/CornerKit/Model.swift` : préfixe « code: » inchangé ; commentaires « CornerDesk » → « CornerDesk ».
- `Sources/CornerKit/Portable.swift` : `AppPaths.applicationSupport` / `defaultIndex` (chemins des dossiers de données).
- `Sources/CornerKit/ModelFiles.swift` : URLs Hugging Face **inchangées** (c'est le modèle Google), mais dossier de cache/chemins par défaut.
- `Sources/CornerKit/Worker.swift` : `fromEnvironment()` lit `$CORNERDESK_*` → `$CORNERDESK_*` (garder l'ancien en repli pendant une version).
- `Sources/cornerdesk/*.swift` : aide `--help`, noms des sous-commandes inchangés, chemins par défaut.

**Swift — app macOS**
- `Resources/Info.plist` : `CFBundleIdentifier`, `CFBundleName`, `CFBundleDisplayName`.
- `Resources/CornerDesk.entitlements` → `CornerDesk.entitlements`.
- `Resources/AppIcon/` + `AppIcon.icns` : nouveaux visuels (voir §2).
- `AppSettings.swift` : nom du domaine UserDefaults (plist `com.cornerdesk.app` → nouveau).
- `Updates.swift` : URL de l'appcast Sparkle.
- Onboarding/StatusMenu/SettingsWindow : textes « CornerDesk ».

**Rust — shell Tauri (Windows/Linux)**
- `shell/src-tauri/tauri.conf.json` (+ 3 variantes OS) : `productName`, `identifier`, `mainBinaryName`.
- `main.rs` (67 occurrences) : logs, chemins de config, events, noms de helpers.
- `settings.rs`, `options.rs`, `updates.rs`, `hotkey.rs` (raccourcis GNOME/KDE nommés « CornerDesk »), `tray_icon.rs`, `launch.rs` (autostart `CornerDesk.desktop`).
- `shell/src-tauri/windows/hooks.nsh` : nom du programme dans « Apps » de Windows.
- `Cargo.toml` : nom du crate et du binaire.

**UI web**
- `shell/ui/*.html` : titres, `<title>`, textes ; `*.css` : variables de marque (§2) ; `*.js` : chaînes « CornerDesk », endpoint d'updates.

**Build / release / CI**
- `build.sh` (nom du .app, Sparkle), `scripts/package-linux.sh` (paquet `cornerdesk`, fichier .desktop, icône), `scripts/package-windows.sh` (NSIS, hooks), `scripts/release.sh`, `scripts/notices.py` (notices licences), `scripts/appcast.py`, `scripts/update-feed.py`, `scripts/dev-run.sh` (dossier `.dev`).
- `.github/workflows/*.yml` : noms des jobs, artefacts, cask Homebrew (`homebrew.yml`), déploiement site.
- `appcast.xml`, `updates/*.json` : nouveaux feeds CornerDesk (les anciens restent pour CornerDesk si le projet original continue).

**Site + docs**
- `website/site.toml` (30 occ.), templates, tout `content/docs/*.md` (commandes CLI à jour : `cornerdesk --help`), FAQ, troubleshooting (28 occ.), README.md racine, CONTRIBUTING.md.
- Domaine + GitHub org/repo : à créer (`cornerdesk/cornerdesk` ?).

### 1.4 Migration des données (si des utilisateurs CornerDesk existent)

Au premier lancement de CornerDesk, détecter l'ancien dossier (`AppPaths`), proposer de **copier**
l'index SQLite et le modèle (865 Mo) vers le nouveau dossier, puis renommer l'ancien en `.old`.
Fichier unique concerné par la migration de settings : l'index (le modèle est réutilisable tel quel,
même SHA-256).

### 1.5 Méthode recommandée

Script PowerShell en 3 passes, avec revue manuelle ensuite :
1. Chaînes visibles (« CornerDesk » → « CornerDesk », « cornerdesk » → « cornerdesk », « cornerdesk » → « cornerdesk », bundle ID, dossiers).
2. Renommage des cibles/fichiers/dossiers (`git mv`).
3. `swift build` + `cargo check` + tests ; corriger ce que le compilateur trouve (les cibles Swift sont typées, donc le compilateur liste tout).
Vérifier en plus : aucune occurrence de `cornerdesk` ne subsiste hors Vendor/Vendor-checksums, LICENSE, NOTICE tierces, et URLs du modèle Google.

**Estimation : 2–4 jours** (majoritairement mécanique ; le site/docs et les flux de release demandent le plus d'attention manuelle).

---

## 2. Charte graphique

### 2.1 Où vit la charte actuelle (inventaire exact)

| Endroit | Contenu |
|---|---|
| `Sources/CornerDeskApp/Components.swift` (l. 9–13) | Palette `Brand` : amber `#F2A22A`, ember `#D97B1A`, moss `#356652`, leaf `#4F8058`, sprout `#A2C78E` (+ dégradés) |
| `shell/ui/panel.css`, `window.css`, `setup.css` (début de chaque fichier) | Mêmes couleurs en variables CSS `--amber --ember --moss --leaf --sprout` (mode clair + sombre) |
| `Resources/AppIcon/` | `appicon.svg`, `menubar.svg`, `tray*.svg/png` (logo « D » en tuiles ambre/mousse), `AppIcon.icon/icon.json` (icône macOS 26) |
| `shell/src-tauri/icons/` | `icon.ico`, `icon.icns`, `icon.png`, variantes (générées depuis la source) |
| `website/static/` | `img/icon.svg`, favicon, `og.png`, captures d'écran |
| `shell/ui/*` + SwiftUI | Textes de marque, slogan « Describe it. Dig it up. », keycaps, onboarding |

### 2.2 Travail à faire

1. **Nouvelle palette** — définir 5 couleurs (équivalents amber/ember/moss/leaf/sprout) + déclinaisons sombre. « CornerDesk » évoque le coin du bureau → piste : bois/chêne + accent vert profond ou bleu ardoise. À valider sur les 3 UI avant de coder.
2. **Nouveau logo** — dérivé de l'architecture d'icônes existante (SVG source unique → génération icns/ico/png via les mêmes outils que `Resources/AppIcon/README.md` décrit) ; état tray normal/paused/dim, variante menubar.
3. **Mécanique** — remplacer la palette dans `Components.swift` (5 constantes + dégradés) et les variables CSS (les 3 fichiers, ~6 lignes chacun + mode sombre). Tout le reste consomme ces variables : **une seule source de vérité par plateforme**.
4. **Nouveau slogan + ton** — « Describe it. Dig it up. » et toutes les expressions « dig » (onboarding, FAQ, site, `WeakerExplainer`, page d'accueil de la fenêtre de recherche) réécrivent. Attention : le verbe « dig » apparaît dans beaucoup de textes marketing.
5. **Captures d'écran démo** (`website/static/img/demo`, `shots`) et `docs/demo.gif` : à refaire après le rename (les UI changeront au minimum de nom et de couleurs).

**Estimation : 3–5 jours** (design inclus).

---

## 3. Compte + Supabase (rechercher depuis n'importe quel appareil)

### 3.1 Supabase en local pour le dev

- `supabase init` à la racine d'un nouveau dossier `cloud/` (ou `supabase/`) du repo ; `supabase start` (Docker : Postgres 15 + pgvector + Auth + Storage + Edge Functions).
- Le client Swift/Rust pointe sur `http://127.0.0.1:54321` en dev ; URLs de prod en variable d'env (`$CORNERDESK_SUPABASE_URL` / clé anon).
- Migrations versionnées dans `supabase/migrations/`.

### 3.2 Schéma de données (côté serveur)

```sql
-- comptes gérés par Supabase Auth (auth.users)

create table devices (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references auth.users(id),
  name text, platform text,           -- macos/windows/linux
  last_seen timestamptz
);

create table collections (            -- = un dossier choisi, ou un connecteur
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references auth.users(id),
  kind text not null,                 -- 'folder' | 'notion' | 'gmail' | 'drive'…
  label text not null,
  sync_enabled boolean default true,
  options jsonb default '{}'
);

create table documents (
  id uuid primary key default gen_random_uuid(),
  collection_id uuid not null references collections(id) on delete cascade,
  user_id uuid not null,
  path text not null,                 -- chemin local OU uri du connecteur
  kind text not null,                 -- screenshot/image/pdf/doc/audio/video/code/mail/note…
  title text, mtime timestamptz, size bigint,
  content_hash text,                  -- pour dédup / résync
  unique (collection_id, path)
);

create table segments (               -- un vecteur = un segment (page, chunk, frame, 30 s…)
  id bigint generated always as identity primary key,
  document_id uuid not null references documents(id) on delete cascade,
  user_id uuid not null,
  segment_kind text not null,         -- page/pageImage/chunk/audio/frame/lines…
  loc text,                           -- « p. 3 », « 0:06 », lignes 12-40
  excerpt text,                       -- extrait court pour l'aperçu distant
  vector halfvec(768),                -- pgvector ; fp16 comme l'index local
  tsv tsvector generated always as
    (to_tsvector('simple', coalesce(excerpt,''))) stored   -- recherche de mots
);
create index on segments using hnsw (vector halfvec_cosine_ops);
create index on segments using gin (tsv);
```

- **RLS** : `using (auth.uid() = user_id)` sur toutes les tables — chaque appareil ne voit que son compte.
- Le `fingerprint` de l'index local (options + version de modèle) devient une contrainte : le serveur refuse des vecteurs d'un modèle différent (comme `IndexStore` le fait déjà localement).

### 3.3 Nouveau module Swift : `CornerKit/Cloud/`

| Fichier | Rôle |
|---|---|
| `CloudClient.swift` | HTTP vers Supabase (auth + REST). Réutilise le style JSON-lines déjà en place pour la forme des messages. |
| `CloudAuth.swift` | Session, token refresh, connexion déconnexion ; stockage secure (Trousseau macOS / credman Windows / secret-service Linux). |
| `CloudSync.swift` | Pousse les diffs de l'index local (`IndexStore` : fichiers ajoutés/modifiés/supprimés + segments + vecteurs fp16) vers Postgres ; pull des documents créés par d'autres appareils. Batchs, reprise, progression — même pattern que `FileFetcher`. |
| `RemoteSearch.swift` | Envoie le vecteur de requête + mots-clés aux Edge Functions, reçoit des `SearchHit` (le type existant est réutilisé tel quel). |

Branchement :
- `Engine.swift` (macOS) et `main.rs` (Tauri) gagnent une phase « cloud connectée » : après chaque `finish(_:)` de l'indexeur, notifier `CloudSync` ; toggle par collection.
- `Searcher` reste le moteur hors-ligne. UI : un switch « Chercher aussi sur mes autres appareils / dans le cloud » + indicateur de synchro.

### 3.4 Edge Functions (recherche hybride côté serveur)

- `search` : entrée = vecteur requête (base64 fp32) + mots + filtres (kinds, collection) → SQL : `ORDER BY 1 - (vector <=> $q)` top-K + rang FTS/full-text, **même fusion de rangs que `Searcher.swift`** (porter la logique `meaning/zGate` en SQL ou en TS dans la fonction). Retourne les `SearchHit` au format exact que l'app consomme déjà.
- `sync-push` / `sync-pull` : endpoints batchés (ou directement PostgREST + RLS, plus simple).
- `devices` : lister/révoquer un appareil (écran du compte).

### 3.5 UI compte

- Nouvelle fenêtre/onglet « Account » (macOS : `SettingsWindow.swift` ; Tauri : `settings.html`) : se connecter, voir les appareils, activer/désactiver la synchro par collection, déconnexion.
- Écran de connexion à l'onboarding (étape optionnelle : l'app reste utilisable sans compte, comme aujourd'hui).

**Estimation : 2–3 semaines** (dont 1 semaine de synchro robuste : diffs, conflits, reprise).

---

## 4. Composio (Gmail, Notion, Drive, Slack…)

### 4.1 Ce que Composio apporte et où il se branche

Composio = API unifiée + coffre OAuth pour ~250 apps (Gmail, Notion, Google Drive, Slack, Calendar…).
Deux architectures possibles :

| Option | Description | Verdict |
|---|---|---|
| A. **App → Composio directement** | L'app détient les tokens Composio de l'utilisateur, récupère le contenu, l'extrait et l'embedde **localement**, ne synchronise que texte+vecteurs | ✅ **Recommandé** : réutilise 100 % du moteur existant (extracteurs texte, embedder, IndexStore, sync) ; les contenus bruts ne quittent pas la machine |
| B. Backend qui ingère tout | Un serveur avec les tokens tire le contenu des connecteurs, extrait, embedde | Plus de « sync serveur », mais serveur = coût GPU/embedding + contenus bruts chez nous. À ne pas faire au démarrage |

### 4.2 Design retenu (option A)

**Côté serveur (Supabase)**
- Table `connections` : `user_id`, `provider` (gmail/notion/drive…), `composio_connected_id`, statut, scopes.
- Token Composio **chiffré** stocké dans Supabase Vault (jamais en clair côté client en prod).
- Edge Function `composio-proxy` : l'app envoie « liste les messages Gmail des 30 derniers jours » → le proxy appelle Composio avec le token du compte → renvoie le contenu. Le token Composio ne descend jamais sur les appareils (ou descend via un token court-lived si latence trop forte — arbitrer en Phase 4).

**Côté app — nouveau module `CornerKit/Connectors/`**

| Fichier | Rôle |
|---|---|
| `ConnectorKit.swift` | Protocole `Connector` : `list(range:) -> [RemoteItem]`, `fetch(item) -> RawContent` |
| `ComposioClient.swift` | Appels via le proxy Supabase |
| `Connectors/Notion.swift` | Pages/blocs Notion → texte + hiérarchie (titre du parent comme contexte, comme `CodeExtractor.place`) |
| `Connectors/Gmail.swift` | Messages/fils → sujet + corps (HTML → `plainText(fromHTML:)` existe déjà) |
| `Connectors/Drive.swift` | Fichiers → téléchargés dans un cache local puis passés aux **extracteurs existants** (PDF, images…) — Drive réutilise toute la chaîne fichier |
| `ConnectorIndex.swift` | Mappe les `RemoteItem` sur des `documents`/`segments` de l'index local avec un `kind` nouveau (`mail`, `note`, `cloudFile`), dédup par content_hash, résync incrémentale |

- Les résultats portent une origine « ☁︎ Notion — fil "Budget 2026" » ; l'ouverture se fait via un lien profond (notion.so, mailto, Drive) — nouveau cas dans `Opener` (macOS `Moments.swift`) et `moments.rs` (Tauri).
- Le code de recherche (`code:`) reste strictement local ; les connecteurs ajoutent des kinds qui n'apparaissent que si le connecteur est activé.

### 4.3 UX

- Réglages → onglet « Connectors » (ou nouvelle entrée « Connect ») : catalogue des apps Composio, bouton « Connecter » → flux OAuth → choix du périmètre (ex. « Gmail : boîte principale, 90 jours »).
- Chaque connexion crée une `collection` synchronisable comme un dossier.

**Estimation : 2–3 semaines** pour Notion + Gmail + Drive (les 3 les plus demandés), ~1 semaine par connecteur supplémentaire.

---

## 5. Roadmap proposée

| Phase | Contenu | Durée estimée | Livrable |
|---|---|---|---|
| **0. Décisions** | Nom de domaine, org GitHub, palette validée, logo, textes de marque, politique de confidentialité | 3–5 j | Charte + assets |
| **1. Rename + charte** | §1 et §2 : script de renommage, git mv des cibles, icônes, CSS/SwiftUI, site, CI, paquets | 1 sem | CornerDesk 0.1 build sur les 3 OS |
| **2. Socle cloud** | `supabase init`, migrations (devices/collections/documents/segments), RLS, Edge Function `search`, module `Cloud/` Swift, UI compte, connexion à l'onboarding | 2 sem | Compte + synchro d'un dossier + recherche multi-appareils |
| **3. Recherche distante fiable** | Fusion de rangs portée côté serveur (parité avec `Searcher`), hors-ligne gracieux, résolution des conflits, indicateurs de synchro | 1 sem | Recherche cloud au niveau de la recherche locale |
| **4. Composio** | Proxy + coffre de tokens, Notion, Gmail, Drive, onglet Connectors, ouverture par lien profond | 2–3 sem | Premiers connecteurs en prod |
| **5. Durcissement** | Chiffrement en transit au repos déjà fourni par Supabase ; éval « confidentialité » ; tests de charge (100k segments) ; site de prod, stores | 1–2 sem | 1.0 |

Total : **~2,5 à 3,5 mois** à raisonner en solo, plus vite en équipe (phases 2/4 parallélisables).

---

## 6. Risques et points d'attention

1. **Promesse de confidentialité** — le README vend « rien ne quitte votre ordinateur ». La v1 cloud doit l'écrire autrement (contenus indexés chiffrés, synchronisés, supprimables). À rédiger avant la phase 2.
2. **Coûts** — pgvector + HNSW sur Supabase : surveiller la taille (768 × fp16 = 1,5 Ko/segment ; un gros Downloads ≈ des centaines de Mo d'index → parement au cloud). Prévoir un plan gratuit limité (ex. 50k segments) et un quota affiché.
3. **Le modèle doit rester identique** — le fingerprint (`IndexOptions.fingerprint` + `WorkerInfo`) doit inclure l'id de la collection côté serveur ; sinon mélanges de vecteurs incompatibles (déjà le cas local, à reproduire).
4. **Composio = dépendance payante** — modéliser `ConnectorKit` derrière un protocole pour pouvoir changer de fournisseur.
5. **Renommage** — les noms de dossiers de données et de tray diffèrent par OS ; la migration 1.4 doit être testée sur les 3 OS avant la release.
6. **Ne pas casser l'essentiel** — la valeur de CornerDesk est le moteur local ; garder le mode 100 % local sans compte comme premier plan (le compte n'ajoute que la synchro).

---

*Document généré le 2026-12-15 à partir de l'analyse complète du dépôt (voir `PLAN.md` pour la carte détaillée du code existant).*