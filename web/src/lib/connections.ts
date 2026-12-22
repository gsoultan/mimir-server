import type { ConnectionSettings } from "../api/gen/mimir/v1/connection_pb";
import { t } from "../i18n";

// What can be connected, by the name the server uses.
export type Kind = "postgres" | "mysql" | "sqlite" | "s3" | "r2" | "other" | "webapi";

// Fields is a connection's settings as the form holds them. Headers are a
// list so a half-typed one keeps its place.
export type Fields = {
  host: string; port: number | ""; database: string; user: string; ssl: string; path: string; raw: boolean;
  endpoint: string; region: string; accountId: string; bucket: string; accessKeyId: string;
  address: string; auth: string; keyIn: string; keyName: string; username: string; headers: { name: string; value: string }[];
  // via names the workers that read a database for the server, for one
  // only machines on their network reach; empty: the server connects.
  via: string[];
};

export const noFields: Fields = {
  host: "", port: "", database: "", user: "", ssl: "prefer", path: "", raw: false,
  endpoint: "", region: "", accountId: "", bucket: "", accessKeyId: "",
  address: "", auth: "none", keyIn: "header", keyName: "X-API-Key", username: "", headers: [], via: [],
};

export function fieldsOf(s?: ConnectionSettings): Fields {
  if (!s) return noFields;
  return {
    host: s.host, port: s.port || "", database: s.database, user: s.user, ssl: s.ssl || "prefer", path: s.path, raw: s.raw,
    endpoint: s.endpoint, region: s.region, accountId: s.accountId, bucket: s.bucket, accessKeyId: s.accessKeyId,
    address: s.address, auth: s.auth || "none", keyIn: s.keyIn || "header", keyName: s.keyName || "X-API-Key", username: s.username,
    headers: Object.entries(s.headers).map(([name, value]) => ({ name, value })), via: [...s.via],
  };
}

// settingsOf is what the server takes. Only a PostgreSQL or MySQL
// database is read through workers, so other kinds send none.
export function settingsOf(f: Fields, kind?: Kind) {
  const headers: Record<string, string> = {};
  for (const h of f.headers) if (h.name.trim()) headers[h.name.trim()] = h.value;
  return {
    host: f.host, port: f.port === "" ? 0 : f.port, database: f.database, user: f.user, ssl: f.ssl, path: f.path, raw: f.raw,
    endpoint: f.endpoint, region: f.region, accountId: f.accountId, bucket: f.bucket, accessKeyId: f.accessKeyId,
    address: f.address, auth: f.auth, keyIn: f.keyIn, keyName: f.keyName, username: f.username, headers,
    via: kind && kind !== "postgres" && kind !== "mysql" ? [] : f.via,
  };
}

// filled says whether the form has what the kind needs, so buttons can wait.
export function filled(kind: Kind, f: Fields, secret: string, hasSecret: boolean) {
  const sec = !!secret || hasSecret;
  switch (kind) {
    case "postgres":
    case "mysql":
      return f.raw ? sec : !!f.host.trim() && !!f.database.trim() && !!f.user.trim();
    case "sqlite":
      return !!f.path.trim();
    case "s3":
    case "r2":
    case "other":
      return !!f.bucket.trim() && !!f.accessKeyId.trim() && sec && (kind !== "r2" || !!f.accountId.trim()) && (kind !== "other" || !!f.endpoint.trim());
    case "webapi":
      return /^https?:\/\/./.test(f.address.trim()) && (f.auth === "none" || sec);
  }
}

// suggestName is a first name for a new connection, from where it points.
export function suggestName(kind: Kind, f: Fields) {
  switch (kind) {
    case "postgres":
    case "mysql":
      return f.database && f.host ? t("{database} on {host}", { database: f.database, host: f.host }) : "";
    case "sqlite":
      return f.path.split("/").pop() ?? "";
    case "webapi":
      try { return new URL(f.address).host; } catch { return ""; }
    default:
      return f.bucket;
  }
}

