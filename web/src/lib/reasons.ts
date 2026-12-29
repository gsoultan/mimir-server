import { lang } from "../i18n";
import en from "../i18n/reasons/en.json";
import id from "../i18n/reasons/id.json";

// Reasons come from the server as codes with values, and are worded here in
// the app's language, the same way the server words them (see
// rust/crates/mimir-visits/src/reasons.rs). The catalogs are copies of the server's
// rust/crates/mimir-visits/src/reasons/*.json; a server test checks they match. To add a
// language, add its JSON on the server, copy it here and list it below.

export type ReasonPartLike = {
  code: string;
  values?: { [key: string]: string };
  parts?: { [key: string]: ReasonPartLike };
  items?: ReasonPartLike[];
};

const catalogs: Record<string, Record<string, string>> = { en, id };

function wording(language: string, code: string, one: boolean): string {
  for (const l of [language, "en"]) {
    const c = catalogs[l] ?? {};
    const single = one ? c[code + ".one"] : undefined;
    if (single !== undefined) return single;
    const usual = c[code];
    if (usual !== undefined) return usual;
  }
  return "";
}

// wordPart words one part.
export function wordPart(p: ReasonPartLike, language: string = lang): string {
  const w = wording(language, p.code, p.values?.n === "1");
  return w.replace(/\{(\w+)\}/g, (_, name: string) => {
    if (name === "items") return (p.items ?? []).map((it) => wordPart(it, language)).join(wording(language, "list.sep", false));
    const q = p.parts?.[name];
    if (q) return wordPart(q, language);
    return p.values?.[name] ?? "";
  });
}

// reasonText words parts as sentences one after another. With no parts it
// is fallback, the server's own English wording.
export function reasonText(parts: ReasonPartLike[] | undefined, fallback = "", language: string = lang): string {
  if (!parts?.length) return fallback;
  const out = parts.map((p) => wordPart(p, language)).filter(Boolean);
  return out.length ? out.join(wording(language, "sentence.sep", false)) : fallback;
}
