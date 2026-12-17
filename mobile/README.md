# CornerDesk Mobile (Expo Go)

Même langage de design que le panneau desktop (moss & amber, coins 18 pt, champ
Spotlight) : une search bar unique qui envoie la question au modèle local, et la
réponse revient dans la conversation.

## Démarrer

```powershell
cd mobile
npx expo start
```

Scanne le QR avec **Expo Go** (téléphone et PC sur le même réseau Wi-Fi).

## Côté PC : exposer le modèle sur le réseau

L'app parle l'API OpenAI (`/v1/chat/completions`, `/v1/models`). Au lancement,
elle vise `http://192.168.1.184:1234/v1` (LM Studio). Choisis ton serveur dans
⚙︎ → presets :

| Serveur | Commande / réglage | URL dans l'app |
|---|---|---|
| LM Studio | Developer → Start Server (port 1234, CORS activé) | `http://192.168.1.184:1234/v1` |
| llama.cpp | `llama-server -m modele.gguf --host 0.0.0.0 --port 8080` | `http://192.168.1.184:8080/v1` |
| Ollama | `ollama serve` (port 11434, OpenAI-compat sous `/v1`) | `http://192.168.1.184:11434/v1` |

Le point vert sous la search bar indique si le serveur répond. Le bouton
« Test connection » de ⚙︎ liste les modèles disponibles.

## Fichiers

- `App.tsx` — écran principal (champ, hero, conversation)
- `src/theme.ts` — palette CornerDesk (clair/sombre)
- `src/llm.ts` — client OpenAI-compatible (timeout 2 min)
- `src/SettingsSheet.tsx` — réglages serveur + test de connexion