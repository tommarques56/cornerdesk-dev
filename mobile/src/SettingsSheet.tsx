import React, { useState } from "react";
import {
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";
import { LinearGradient } from "expo-linear-gradient";
import { palette, radius, spacing, type Theme } from "./theme";
import { listModels } from "./llm";

interface Props {
  visible: boolean;
  theme: Theme;
  baseUrl: string;
  model: string;
  onClose: () => void;
  onSave: (baseUrl: string, model: string) => void;
}

/** Quick presets for the usual local servers, on the LAN. */
const PRESETS: { label: string; url: string }[] = [
  { label: "LM Studio · 1234", url: "http://192.168.1.184:1234/v1" },
  { label: "llama.cpp · 8080", url: "http://192.168.1.184:8080/v1" },
  { label: "Ollama · 11434", url: "http://192.168.1.184:11434/v1" },
];

export function SettingsSheet({ visible, theme, baseUrl, model, onClose, onSave }: Props) {
  return (
    <Modal visible={visible} transparent animationType="slide" onRequestClose={onClose}>
      <Pressable style={styles.scrim} onPress={onClose}>
        {/* Remount on every open so the fields start fresh from the saved values. */}
        <SheetBody
          key={visible ? "open" : "closed"}
          theme={theme}
          baseUrl={baseUrl}
          model={model}
          onClose={onClose}
          onSave={onSave}
        />
      </Pressable>
    </Modal>
  );
}

function SheetBody({ theme, baseUrl, model, onClose, onSave }: Omit<Props, "visible">) {
  const [url, setUrl] = useState(baseUrl);
  const [picked, setPicked] = useState(model);
  const [models, setModels] = useState<string[]>([]);
  const [status, setStatus] = useState<"idle" | "testing" | "ok" | "fail">("idle");
  const [detail, setDetail] = useState("");

  const test = async () => {
    setStatus("testing");
    setDetail("");
    try {
      const list = await listModels(url);
      setModels(list);
      if (!picked && list.length > 0) setPicked(list[0]);
      setStatus("ok");
      setDetail(list.length > 0 ? `${list.length} model${list.length > 1 ? "s" : ""} found` : "Connected — no models listed");
    } catch (e) {
      setStatus("fail");
      setDetail(e instanceof Error ? e.message : "Cannot reach the server");
      setModels([]);
    }
  };

  const statusColor =
    status === "ok" ? palette.leaf : status === "fail" ? palette.ember : theme.tertiary;

  return (
    <Pressable style={[styles.sheet, { backgroundColor: theme.inputBg, borderColor: theme.line }]}>
          <View style={styles.grabber} />
          <Text style={[styles.title, { color: theme.text }]}>Local server</Text>
          <Text style={[styles.hint, { color: theme.secondary }]}>
            The phone and the PC must be on the same network. Point this at the machine
            running the model.
          </Text>

          <Text style={[styles.label, { color: theme.secondary }]}>Server URL</Text>
          <TextInput
            value={url}
            onChangeText={(t) => {
              setUrl(t);
              setStatus("idle");
            }}
            autoCapitalize="none"
            autoCorrect={false}
            keyboardType="url"
            placeholder="http://192.168.1.184:1234/v1"
            placeholderTextColor={theme.tertiary}
            style={[
              styles.input,
              { backgroundColor: theme.surface, color: theme.text, borderColor: theme.line },
            ]}
          />

          <View style={styles.presets}>
            {PRESETS.map((p) => (
              <Pressable
                key={p.url}
                onPress={() => {
                  setUrl(p.url);
                  setStatus("idle");
                }}
                style={[
                  styles.preset,
                  {
                    backgroundColor: url === p.url ? theme.mark : theme.chip,
                  },
                ]}
              >
                <Text style={[styles.presetText, { color: theme.text }]}>{p.label}</Text>
              </Pressable>
            ))}
          </View>

          <Text style={[styles.label, { color: theme.secondary }]}>Model</Text>
          {models.length > 0 ? (
            <ScrollView horizontal showsHorizontalScrollIndicator={false} style={styles.modelsRow}>
              {models.map((m) => (
                <Pressable
                  key={m}
                  onPress={() => setPicked(m)}
                  style={[
                    styles.preset,
                    { backgroundColor: picked === m ? theme.mark : theme.chip },
                  ]}
                >
                  <Text style={[styles.presetText, { color: theme.text }]}>{m}</Text>
                </Pressable>
              ))}
            </ScrollView>
          ) : (
            <TextInput
              value={picked}
              onChangeText={setPicked}
              autoCapitalize="none"
              autoCorrect={false}
              placeholder="Leave empty to use the server default"
              placeholderTextColor={theme.tertiary}
              style={[
                styles.input,
                { backgroundColor: theme.surface, color: theme.text, borderColor: theme.line },
              ]}
            />
          )}

          <View style={styles.row}>
            <Pressable
              onPress={test}
              style={({ pressed }) => [
                styles.testBtn,
                { backgroundColor: theme.chip, opacity: pressed ? 0.7 : 1 },
              ]}
            >
              <Text style={{ color: theme.text, fontWeight: "600" }}>
                {status === "testing" ? "Testing…" : "Test connection"}
              </Text>
            </Pressable>
            <View style={styles.statusWrap}>
              <View style={[styles.dot, { backgroundColor: statusColor }]} />
              {!!detail && (
                <Text style={[styles.detail, { color: theme.secondary }]} numberOfLines={2}>
                  {detail}
                </Text>
              )}
            </View>
          </View>

          <Pressable
            onPress={() => {
              onSave(url.trim(), picked.trim());
              onClose();
            }}
            style={({ pressed }) => [{ opacity: pressed ? 0.85 : 1 }, styles.saveWrap]}
          >
            <LinearGradient
              colors={[palette.amber, palette.ember]}
              start={{ x: 0, y: 0 }}
              end={{ x: 1, y: 1 }}
              style={styles.saveBtn}
            >
              <Text style={styles.saveText}>Save</Text>
            </LinearGradient>
          </Pressable>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  scrim: { flex: 1, backgroundColor: "rgba(0,0,0,0.45)", justifyContent: "flex-end" },
  sheet: {
    borderTopLeftRadius: radius.card,
    borderTopRightRadius: radius.card,
    padding: spacing.l,
    paddingBottom: 34,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  grabber: {
    alignSelf: "center",
    width: 40,
    height: 5,
    borderRadius: 3,
    backgroundColor: "rgba(140,140,150,0.4)",
    marginBottom: spacing.m,
  },
  title: { fontSize: 20, fontWeight: "700", marginBottom: 4 },
  hint: { fontSize: 13, lineHeight: 18, marginBottom: spacing.m },
  label: {
    fontSize: 11,
    fontWeight: "700",
    textTransform: "uppercase",
    letterSpacing: 0.6,
    marginBottom: 6,
    marginTop: spacing.s,
  },
  input: {
    borderWidth: StyleSheet.hairlineWidth,
    borderRadius: radius.field,
    paddingHorizontal: 14,
    paddingVertical: 12,
    fontSize: 15,
  },
  presets: { flexDirection: "row", flexWrap: "wrap", gap: 8, marginTop: spacing.s },
  modelsRow: { marginTop: 2 },
  preset: {
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderRadius: radius.pill,
  },
  presetText: { fontSize: 12.5, fontWeight: "600" },
  row: { flexDirection: "row", alignItems: "center", gap: 12, marginTop: spacing.m },
  testBtn: {
    paddingHorizontal: 14,
    paddingVertical: 10,
    borderRadius: radius.pill,
  },
  statusWrap: { flex: 1, flexDirection: "row", alignItems: "center", gap: 8 },
  dot: { width: 8, height: 8, borderRadius: 4 },
  detail: { flex: 1, fontSize: 12 },
  saveWrap: { marginTop: spacing.m },
  saveBtn: {
    borderRadius: radius.field,
    paddingVertical: 14,
    alignItems: "center",
  },
  saveText: { color: "#fff", fontSize: 16, fontWeight: "700" },
});