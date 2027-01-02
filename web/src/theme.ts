import { createTheme, type CSSVariablesResolver, type MantineColorsTuple } from "@mantine/core";

// The brand teal. Shade 7 (#0E6B5C) is the primary in light mode; dark mode
// uses a lighter shade so it reads on a dark page.
const teal: MantineColorsTuple = [
  "#E2F1EC", "#C6E4DA", "#A0D2C2", "#76BDA8", "#4FA78E",
  "#2E9178", "#1B7D67", "#0E6B5C", "#0A5246", "#063A31",
];

// Warm greys with a hint of green, so teal feels at home on them.
const gray: MantineColorsTuple = [
  "#F6F6F2", "#EFEFE9", "#E3E4DD", "#D2D4CB", "#ADB3AD",
  "#7A8580", "#4B5752", "#3A4541", "#25302C", "#15201C",
];

// Dark mode surfaces, from text (0) to the page itself (7) and below.
const dark: MantineColorsTuple = [
  "#E8EEEB", "#AEB9B4", "#7F8B86", "#4A5853", "#33403B",
  "#25302C", "#1C2622", "#161E1B", "#0F1513", "#0A0F0D",
];

// "Learning" and other work in progress.
const violet: MantineColorsTuple = [
  "#F0EBFB", "#E0D5F7", "#C5B2F0", "#A98DE8", "#8F6CE0",
  "#7C55D9", "#6941C6", "#5634A6", "#432886", "#311D66",
];

export const theme = createTheme({
  primaryColor: "teal",
  primaryShade: { light: 7, dark: 4 },
  colors: { teal, gray, dark, violet },
  fontFamily: "'Figtree Variable', system-ui, sans-serif",
  fontFamilyMonospace: "ui-monospace, 'SFMono-Regular', Menlo, Consolas, monospace",
  headings: {
    fontFamily: "'Bricolage Grotesque Variable', 'Figtree Variable', sans-serif",
    fontWeight: "700",
    sizes: {
      h1: { fontSize: "clamp(1.75rem, 1.35rem + 1.7vw, 2.375rem)", lineHeight: "1.12" },
      h2: { fontSize: "1.25rem", lineHeight: "1.3" },
      h3: { fontSize: "1.0625rem", lineHeight: "1.3" },
    },
  },
  // Nothing is smaller than 13px, and what people read is 15 or 16.
  fontSizes: { xs: "0.8125rem", sm: "0.9375rem", md: "1rem", lg: "1.125rem", xl: "1.25rem" },
  lineHeights: { xs: "1.45", sm: "1.5", md: "1.5", lg: "1.5", xl: "1.45" },
  radius: { xs: "4px", sm: "8px", md: "10px", lg: "16px", xl: "20px" },
  defaultRadius: "md",
  cursorType: "pointer",
  autoContrast: true,
  focusRing: "auto",
  components: {
    // Buttons are a whole finger high, and a long label wraps rather than
    // being cut off.
    Button: {
      defaultProps: { size: "md" },
      vars: (_: unknown, p: { size?: string | number }) => ({ root: { "--button-height": { xs: "36px", sm: "42px", md: "48px", lg: "52px", "compact-xs": "28px", "compact-sm": "32px", "compact-md": "36px" }[String(p.size ?? "md")] } }),
      classNames: { root: "m-btn", label: "m-btn-label" },
    },
    ActionIcon: { defaultProps: { size: "lg" } },
    Card: { defaultProps: { radius: "lg" }, classNames: { root: "m-card" }, vars: (_: unknown, p: { padding?: string | number }) => ({ root: { "--card-padding": { md: "clamp(14px, 3vw, 20px)", lg: "var(--k-pad)", xl: "var(--k-pad)" }[String(p.padding ?? "lg")] } }) },
    Paper: { defaultProps: { radius: "lg" }, classNames: { root: "m-paper" } },
    // Fields are white with a clear edge, so people see where to type.
    Input: { defaultProps: { size: "md" }, classNames: { input: "m-input", wrapper: "m-input-wrap" }, vars: (_: unknown, p: { size?: string }) => ({ wrapper: { "--input-height": { xs: "36px", sm: "42px", md: "48px", lg: "52px" }[p.size ?? "md"] } }) },
    InputWrapper: { defaultProps: { size: "md" }, classNames: { label: "m-label", description: "m-desc" } },
    Badge: { defaultProps: { variant: "light", radius: "xl" }, styles: { root: { textTransform: "none", fontWeight: 650, letterSpacing: 0 } } },
    Checkbox: { defaultProps: { size: "md" } },
    Radio: { defaultProps: { size: "md" } },
    Switch: { defaultProps: { size: "md" } },
    SegmentedControl: { defaultProps: { size: "md", radius: "md" } },
    Modal: { defaultProps: { centered: true, radius: "lg", padding: "lg", overlayProps: { backgroundOpacity: 0.4, blur: 2 } }, classNames: { title: "m-modal-title" } },
    Drawer: { defaultProps: { overlayProps: { backgroundOpacity: 0.4, blur: 2 } } },
    Menu: { defaultProps: { radius: "md", shadow: "md" } },
    Tooltip: { defaultProps: { radius: "md" } },
    Table: { defaultProps: { verticalSpacing: "sm", horizontalSpacing: "md" } },
    Tabs: { classNames: { list: "m-tabs-list", tab: "m-tab" } },
    Alert: { defaultProps: { radius: "lg", variant: "light" } },
    Progress: { defaultProps: { radius: "xl" } },
    TextInput: { defaultProps: { radius: "md" } },
    Notification: { defaultProps: { radius: "lg" } },
  },
});

// Page and line colors for each scheme, shared with the hand-written CSS
// in styles.css through --mimir-* variables.
export const resolver: CSSVariablesResolver = () => ({
  variables: {},
  light: {
    "--mantine-color-body": "#FBFBF9",
    "--mantine-color-text": "#15201C",
    "--mantine-color-dimmed": "#4B5752",
    "--mantine-color-default": "#FFFFFF",
    "--mantine-color-default-border": "#E6E7E0",
    "--mantine-color-default-hover": "#EFEFE9",
    "--mimir-surface": "#FFFFFF",
    "--mimir-sunken": "#EFEFE9",
    "--mimir-line": "#ECECE6",
    "--mimir-faint": "#5B6763",
    "--mimir-side": "#F6F6F2",
    "--mimir-shadow": "0 1px 2px rgba(21,32,28,.05), 0 8px 24px rgba(21,32,28,.05)",
    "--mimir-code": "#F3F4EF",
  },
  dark: {
    "--mantine-color-body": "#0F1513",
    "--mantine-color-text": "#E8EEEB",
    "--mantine-color-dimmed": "#AEB9B4",
    "--mantine-color-default": "#161E1B",
    "--mantine-color-default-border": "#222C28",
    "--mantine-color-default-hover": "#1C2622",
    "--mimir-surface": "#161E1B",
    "--mimir-sunken": "#1C2622",
    "--mimir-line": "#1E2825",
    "--mimir-faint": "#7F8B86",
    "--mimir-side": "#0B100E",
    "--mimir-shadow": "0 10px 30px rgba(0,0,0,.22)",
    "--mimir-code": "#101714",
  },
});
