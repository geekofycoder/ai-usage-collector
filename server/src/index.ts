// aic upload Worker — the only way into the R2 bucket.
//
//   GET /v1/ping                      → 200 "ok" (connectivity check for `aic status`)
//   PUT /v1/upload/<relative path>    → stores <Folder_Name>/<relative path> in R2
//
// Upload-only: there is no route that lists, reads or deletes anything, so the shared key
// built into `aic` can never be used to see anyone's data. The folder name comes from the
// uploader's work email (priya.sharma@x.com → Priya_Sharma), computed here so the
// rule lives in one place (the CLI mirrors it only for display).

export interface Env {
  BUCKET: R2Bucket;
  UPLOAD_KEY: string;
  /** Optional: only accept emails at this domain, e.g. "company.com". */
  EMAIL_DOMAIN?: string;
}

const MAX_BYTES = 95 * 1024 * 1024; // Workers accept request bodies up to 100 MB
const TOOL_DIRS = new Set([".claude", ".codex", ".cursor"]);
const SEGMENT = /^[A-Za-z0-9._-]{1,120}$/;
const EMAIL = /^[a-z0-9._+-]+@[a-z0-9-]+(\.[a-z0-9-]+)+$/;

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    if (req.method === "GET" && url.pathname === "/v1/ping") return text("ok", 200);

    const prefix = "/v1/upload/";
    if (req.method !== "PUT" || !url.pathname.startsWith(prefix)) return text("not found", 404);

    if (!(await sameSecret(req.headers.get("x-aic-key") ?? "", env.UPLOAD_KEY ?? ""))) {
      return text("upload key rejected", 401);
    }

    const rel = url.pathname.slice(prefix.length);
    if (!validPath(rel)) return text("bad path", 400);

    const meta = decodeMeta(req.headers.get("x-aic-meta"));
    if (!meta) return text("bad metadata", 400);
    const email = String(meta.email ?? "").trim().toLowerCase();
    if (!EMAIL.test(email)) return text("bad email", 400);
    if (env.EMAIL_DOMAIN && !email.endsWith("@" + env.EMAIL_DOMAIN.toLowerCase())) {
      return text(`use your @${env.EMAIL_DOMAIN} email`, 400);
    }
    const folder = folderName(email);
    if (!folder) return text("bad email", 400);

    const size = Number(req.headers.get("content-length") ?? "");
    if (!Number.isFinite(size) || size <= 0) return text("content-length required", 411);
    if (size > MAX_BYTES) return text("too large", 413);
    if (!req.body) return text("empty body", 400);

    const key = `${folder}/${rel}`;
    await env.BUCKET.put(key, req.body, {
      httpMetadata: { contentType: "application/gzip" },
      customMetadata: {
        email,
        tool: str(meta.tool, 20),
        session: str(meta.session, 100),
        title: str(meta.title, 200),
        project: str(meta.project, 100),
        started: str(meta.started, 40),
        ended: str(meta.ended, 40),
        msgs: str(meta.msgs, 20),
        sha256: str(meta.sha256, 64),
        aic: str(meta.aic, 20),
        uploaded: new Date().toISOString(),
      },
    });
    return Response.json({ ok: true, key }, { status: 201 });
  },
};

/** `<.claude|.codex|.cursor>/…/<name>.jsonl.gz`, safe characters only, no `.`/`..`. */
export function validPath(rel: string): boolean {
  if (rel.length > 512 || !rel.endsWith(".jsonl.gz")) return false;
  const parts = rel.split("/");
  if (parts.length < 2 || parts.length > 12 || !TOOL_DIRS.has(parts[0])) return false;
  return parts.every((p) => SEGMENT.test(p) && p !== "." && p !== "..");
}

/** priya.sharma@x.com → Priya_Sharma (same rule as the CLI's identity::folder_name). */
export function folderName(email: string): string {
  const local = email.split("@")[0] ?? "";
  return local
    .split(/[._-]/)
    .map((p) => p.replace(/[^A-Za-z0-9]/g, ""))
    .filter((p) => p.length > 0)
    .map((p) => p[0].toUpperCase() + p.slice(1).toLowerCase())
    .join("_");
}

function decodeMeta(h: string | null): Record<string, unknown> | null {
  if (!h || h.length > 8192) return null;
  try {
    const b64 = h.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((h.length + 3) % 4);
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    const v = JSON.parse(new TextDecoder().decode(bytes));
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

/** Constant-time comparison (hash both so lengths match). */
async function sameSecret(given: string, expected: string): Promise<boolean> {
  if (!expected) return false;
  const enc = new TextEncoder();
  const [a, b] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(given)),
    crypto.subtle.digest("SHA-256", enc.encode(expected)),
  ]);
  return (crypto.subtle as unknown as { timingSafeEqual(a: ArrayBuffer, b: ArrayBuffer): boolean }).timingSafeEqual(a, b);
}

function str(v: unknown, max: number): string {
  return v === undefined || v === null ? "" : String(v).slice(0, max);
}

function text(body: string, status: number): Response {
  return new Response(body, { status, headers: { "content-type": "text/plain; charset=utf-8" } });
}
