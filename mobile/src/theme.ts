/**
 * CornerDesk's design language, carried over from the desktop panel
 * (shell/ui/panel.css): moss and amber, 18pt corners, glass surfaces,
 * hairlines lighter than a card's, accent-tinted selection.
 */

export const palette = {
  amber: "#f2a22a",
  ember: "#d97b1a",
  moss: "#356652",
  leaf: "#4f8058",
  sprout: "#a2c78e",
} as const;

export interface Theme {
  dark: boolean;
  surface: string;      // page background
  glass: string;        // panel / card background
  text: string;
  secondary: string;
  tertiary: string;
  line: string;         // hairline separator
  hover: string;        // pressed row
  chip: string;         // small pill background
  mark: string;         // search-term highlight tint
  bubbleUser: string;
  bubbleAssistant: string;
  inputBg: string;
  shadow: string;
}

export const lightTheme: Theme = {
  dark: false,
  surface: "#f4f4f6",
  glass: "rgba(250, 250, 252, 0.96)",
  text: "#1d1d1f",
  secondary: "#6e6e73",
  tertiary: "#86868b",
  line: "rgba(0, 0, 0, 0.09)",
  hover: "rgba(0, 0, 0, 0.05)",
  chip: "rgba(0, 0, 0, 0.06)",
  mark: "rgba(242, 162, 42, 0.28)",
  bubbleUser: "rgba(242, 162, 42, 0.16)",
  bubbleAssistant: "#ffffff",
  inputBg: "#ffffff",
  shadow: "rgba(0, 0, 0, 0.18)",
};

export const darkTheme: Theme = {
  dark: true,
  surface: "#171719",
  glass: "rgba(30, 30, 32, 0.96)",
  text: "#f2f2f7",
  secondary: "#a1a1a6",
  tertiary: "#a1a1a6",
  line: "rgba(255, 255, 255, 0.1)",
  hover: "rgba(255, 255, 255, 0.06)",
  chip: "rgba(255, 255, 255, 0.09)",
  mark: "rgba(242, 162, 42, 0.35)",
  bubbleUser: "rgba(242, 162, 42, 0.2)",
  bubbleAssistant: "#26262a",
  inputBg: "#232326",
  shadow: "rgba(0, 0, 0, 0.5)",
};

export const radius = {
  card: 18,   // the panel's corner
  field: 16,  // the search field
  bubble: 16,
  pill: 99,
} as const;

export const spacing = {
  s: 8,
  m: 14,
  l: 18,
} as const;