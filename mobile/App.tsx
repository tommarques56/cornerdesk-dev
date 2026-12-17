import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  FlatList,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  View,
  useColorScheme,
} from "react-native";
import { StatusBar } from "expo-status-bar";
import { SafeAreaProvider, SafeAreaView } from "react-native-safe-area-context";
import * as Haptics from "expo-haptics";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { LinearGradient } from "expo-linear-gradient";
import { darkTheme, lightTheme, palette, radius, spacing } from "./src/theme";
import { chat, listModels, type ChatMessage, type DisplayMessage } from "./src/llm";
import { SettingsSheet } from "./src/SettingsSheet";

const DEFAULT_URL = "http://192.168.1.184:1234/v1";
const EXAMPLES = ["payment error screenshot", "zebra in a video", "what can you do?"];

let idSeed = 0;
const nextId = () => `m${++idSeed}-${Date.now()}`;

export default function App() {
  const scheme = useColorScheme();
  const theme = scheme === "dark" ? darkTheme : lightTheme;

  const [query, setQuery] = useState("");
  const [messages, setMessages] = useState<DisplayMessage[]>([]);
  const [busy, setBusy] = useState(false);
  const [baseUrl, setBaseUrl] = useState(DEFAULT_URL);
  const [model, setModel] = useState("");
  const [online, setOnline] = useState<null | boolean>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [loaded, setLoaded] = useState(false);

  const listRef = useRef<FlatList<DisplayMessage>>(null);
  const inputRef = useRef<React.ComponentRef<typeof TextInput>>(null);

  // Restore the saved server + conversation.
  useEffect(() => {
    (async () => {
      try {
        const [url, savedModel, savedMessages] = await AsyncStorage.multiGet([
          "cornerdesk.baseUrl",
          "cornerdesk.model",
          "cornerdesk.messages",
        ]);
        if (url[1]) setBaseUrl(url[1]);
        if (savedModel[1]) setModel(savedModel[1]);
        if (savedMessages[1]) setMessages(JSON.parse(savedMessages[1]));
      } catch {
        // first run or corrupt cache: stay on defaults
      }
      setLoaded(true);
    })();
  }, []);

  // Probe the server whenever the URL changes.
  useEffect(() => {
    if (!loaded) return;
    let cancelled = false;
    setOnline(null);
    listModels(baseUrl)
      .then((models) => {
        if (cancelled) return;
        setOnline(true);
        if (!model && models.length > 0) setModel(models[0]);
      })
      .catch(() => !cancelled && setOnline(false));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [baseUrl, loaded]);

  const persist = useCallback((next: DisplayMessage[]) => {
    AsyncStorage.setItem("cornerdesk.messages", JSON.stringify(next.slice(-60))).catch(() => {});
  }, []);

  const send = useCallback(async () => {
    const text = query.trim();
    if (!text || busy) return;
    Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light).catch(() => {});
    setQuery("");
    const userMsg: DisplayMessage = { id: nextId(), role: "user", text, ts: Date.now() };
    const history: ChatMessage[] = [...messages, userMsg]
      .slice(-12)
      .map((m) => ({ role: m.role, content: m.text }));
    setMessages((prev) => {
      const next = [...prev, userMsg];
      persist(next);
      return next;
    });
    setBusy(true);
    try {
      const answer = await chat(baseUrl, model, history);
      const reply: DisplayMessage = { id: nextId(), role: "assistant", text: answer, ts: Date.now() };
      setMessages((prev) => {
        const next = [...prev, reply];
        persist(next);
        return next;
      });
    } catch (e) {
      const err: DisplayMessage = {
        id: nextId(),
        role: "assistant",
        text:
          e instanceof Error && e.message.includes("abort")
            ? "The model took too long to answer."
            : `Could not reach the model — ${e instanceof Error ? e.message : "unknown error"}. ` +
              "Check that the server runs on the PC and both devices share the same network.",
        ts: Date.now(),
        error: true,
      };
      setMessages((prev) => {
        const next = [...prev, err];
        persist(next);
        return next;
      });
    } finally {
      setBusy(false);
    }
  }, [query, busy, messages, baseUrl, model, persist]);

  const empty = messages.length === 0;

  return (
    <SafeAreaProvider>
      <StatusBar style={theme.dark ? "light" : "dark"} />
      <SafeAreaView style={[styles.safe, { backgroundColor: theme.surface }]} edges={["top"]}>
        <KeyboardAvoidingView
          style={styles.flex}
          behavior={Platform.OS === "ios" ? "padding" : undefined}
        >
          {/* — The field: CornerDesk's glass search bar, magnifier in the brand gradient — */}
          <View
            style={[
              styles.fieldCard,
              { backgroundColor: theme.inputBg, borderColor: theme.line },
            ]}
          >
            <LinearGradient
              colors={[palette.amber, palette.ember]}
              start={{ x: 0, y: 0 }}
              end={{ x: 1, y: 1 }}
              style={styles.glassBadge}
            >
              <View style={styles.glassDot} />
              <View style={styles.glassHandle} />
            </LinearGradient>
            <TextInput
              ref={inputRef}
              value={query}
              onChangeText={setQuery}
              onSubmitEditing={send}
              returnKeyType="send"
              placeholder="Describe it…"
              placeholderTextColor={theme.tertiary}
              style={[styles.input, { color: theme.text }]}
              blurOnSubmit={false}
            />
            <Pressable
              onPress={send}
              disabled={!query.trim() || busy}
              style={({ pressed }) => [
                styles.sendBtn,
                {
                  backgroundColor: query.trim() && !busy ? palette.amber : theme.chip,
                  opacity: pressed ? 0.8 : 1,
                },
              ]}
            >
              <Text
                style={{
                  color: query.trim() && !busy ? "#fff" : theme.tertiary,
                  fontSize: 18,
                  fontWeight: "700",
                }}
              >
                ↑
              </Text>
            </Pressable>
            <Pressable
              onPress={() => setShowSettings(true)}
              style={({ pressed }) => [{ opacity: pressed ? 0.6 : 1, marginLeft: 2 }]}
            >
              <Text style={{ fontSize: 18 }}>⚙︎</Text>
            </Pressable>
          </View>

          {/* Status line: where we are connected */}
          <View style={styles.statusRow}>
            <View
              style={[
                styles.dot,
                {
                  backgroundColor:
                    online === null ? palette.amber : online ? palette.leaf : palette.ember,
                },
              ]}
            />
            <Text style={[styles.statusText, { color: theme.secondary }]} numberOfLines={1}>
              {online === null
                ? "Connecting to the local server…"
                : online
                  ? `Connected · ${model || "server default"}`
                  : "Offline — tap ⚙︎ to set the server"}
            </Text>
          </View>

          {empty ? (
            /* — Hero: the quiet state, like the empty Spotlight panel — */
            <View style={styles.hero}>
              <LinearGradient
                colors={[palette.moss, palette.leaf]}
                start={{ x: 0, y: 0 }}
                end={{ x: 1, y: 1 }}
                style={styles.heroLogo}
              >
                <Text style={styles.heroLogoText}>C</Text>
              </LinearGradient>
              <Text style={[styles.heroTitle, { color: theme.text }]}>CornerDesk</Text>
              <Text style={[styles.heroSub, { color: theme.secondary }]}>
                Your local model, one field away.
              </Text>
              <View style={styles.chips}>
                {EXAMPLES.map((ex) => (
                  <Pressable
                    key={ex}
                    onPress={() => {
                      setQuery(ex);
                      inputRef.current?.focus();
                    }}
                    style={({ pressed }) => [
                      styles.chip,
                      { backgroundColor: theme.chip, opacity: pressed ? 0.7 : 1 },
                    ]}
                  >
                    <Text style={{ color: theme.secondary, fontSize: 12.5 }}>{ex}</Text>
                  </Pressable>
                ))}
              </View>
            </View>
          ) : (
            <FlatList
              ref={listRef}
              data={messages}
              keyExtractor={(m) => m.id}
              contentContainerStyle={styles.listContent}
              onContentSizeChange={() => listRef.current?.scrollToEnd({ animated: false })}
              keyboardDismissMode="interactive"
              renderItem={({ item }) => (
                <View
                  style={[
                    styles.bubble,
                    item.role === "user"
                      ? [styles.bubbleUser, { backgroundColor: theme.bubbleUser }]
                      : [
                          styles.bubbleAi,
                          { backgroundColor: theme.bubbleAssistant, borderColor: theme.line },
                        ],
                  ]}
                >
                  {item.role === "assistant" && !item.error && (
                    <View style={styles.aiTag}>
                      <View style={[styles.dot, { backgroundColor: palette.sprout }]} />
                      <Text style={{ color: theme.tertiary, fontSize: 11, fontWeight: "700" }}>
                        CornerDesk
                      </Text>
                    </View>
                  )}
                  <Text style={[styles.bubbleText, { color: item.error ? palette.ember : theme.text }]}>
                    {item.text}
                  </Text>
                </View>
              )}
              ListFooterComponent={
                busy ? (
                  <View
                    style={[
                      styles.bubble,
                      styles.bubbleAi,
                      { backgroundColor: theme.bubbleAssistant, borderColor: theme.line },
                    ]}
                  >
                    <Text style={{ color: theme.tertiary, fontSize: 13 }}>Thinking…</Text>
                  </View>
                ) : undefined
              }
            />
          )}
        </KeyboardAvoidingView>

        <SettingsSheet
          visible={showSettings}
          theme={theme}
          baseUrl={baseUrl}
          model={model}
          onClose={() => setShowSettings(false)}
          onSave={(url, m) => {
            setBaseUrl(url);
            setModel(m);
            AsyncStorage.multiSet([
              ["cornerdesk.baseUrl", url],
              ["cornerdesk.model", m],
            ]).catch(() => {});
          }}
        />
      </SafeAreaView>
    </SafeAreaProvider>
  );
}

const styles = StyleSheet.create({
  safe: { flex: 1 },
  flex: { flex: 1, paddingHorizontal: spacing.m },
  fieldCard: {
    flexDirection: "row",
    alignItems: "center",
    gap: 11,
    height: 56,
    borderRadius: radius.field,
    borderWidth: StyleSheet.hairlineWidth,
    paddingHorizontal: 14,
    marginTop: spacing.s,
    shadowColor: "#000",
    shadowOpacity: 0.08,
    shadowRadius: 12,
    shadowOffset: { width: 0, height: 4 },
    elevation: 3,
  },
  glassBadge: {
    width: 26,
    height: 26,
    borderRadius: 8,
    alignItems: "center",
    justifyContent: "center",
  },
  glassDot: {
    width: 10,
    height: 10,
    borderRadius: 5,
    borderWidth: 2,
    borderColor: "#fff",
  },
  glassHandle: {
    position: "absolute",
    width: 5,
    height: 2,
    backgroundColor: "#fff",
    borderRadius: 1,
    right: 4,
    bottom: 6,
    transform: [{ rotate: "45deg" }],
  },
  input: { flex: 1, fontSize: 18, paddingVertical: 0 },
  sendBtn: {
    width: 34,
    height: 34,
    borderRadius: 17,
    alignItems: "center",
    justifyContent: "center",
  },
  statusRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 7,
    paddingHorizontal: 6,
    paddingVertical: 10,
  },
  dot: { width: 7, height: 7, borderRadius: 4 },
  statusText: { fontSize: 12, flexShrink: 1 },
  hero: { flex: 1, alignItems: "center", justifyContent: "center", paddingBottom: 60 },
  heroLogo: {
    width: 72,
    height: 72,
    borderRadius: 22,
    alignItems: "center",
    justifyContent: "center",
    marginBottom: spacing.m,
    shadowColor: palette.moss,
    shadowOpacity: 0.4,
    shadowRadius: 18,
    shadowOffset: { width: 0, height: 8 },
    elevation: 8,
  },
  heroLogoText: { color: "#fff", fontSize: 34, fontWeight: "800" },
  heroTitle: { fontSize: 24, fontWeight: "800", marginBottom: 4 },
  heroSub: { fontSize: 14, marginBottom: spacing.l },
  chips: {
    flexDirection: "row",
    flexWrap: "wrap",
    justifyContent: "center",
    gap: 8,
    paddingHorizontal: 20,
  },
  chip: { paddingHorizontal: 12, paddingVertical: 8, borderRadius: radius.pill },
  listContent: { paddingBottom: 24, gap: 10 },
  bubble: {
    maxWidth: "86%",
    borderRadius: radius.bubble,
    paddingHorizontal: 14,
    paddingVertical: 10,
  },
  bubbleUser: { alignSelf: "flex-end", borderBottomRightRadius: 6 },
  bubbleAi: {
    alignSelf: "flex-start",
    borderBottomLeftRadius: 6,
    borderWidth: StyleSheet.hairlineWidth,
  },
  bubbleText: { fontSize: 15, lineHeight: 21 },
  aiTag: { flexDirection: "row", alignItems: "center", gap: 6, marginBottom: 4 },
});