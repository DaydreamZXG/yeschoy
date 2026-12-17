/**
 * YesChoy 反馈中转（Cloudflare Worker）。
 *
 * 客户端把用户写的反馈 POST 到这里，这里替它在 GitHub 上开一个 issue。
 * 为什么要有这一层：开 issue 要 GitHub 令牌，令牌放进客户端等于公开；放在这里，
 * 客户端只知道一个网址。
 *
 * 接口只有一个：`POST /feedback`，请求体见 `FIELDS`，回 `{ ok, number, url }`。
 * 部署和配置见同目录的 README.md。
 */

/** 整个请求体的上限。诊断信息最长，其余都很短。 */
const MAX_BODY_BYTES = 32 * 1024;

/** 每个字段最多多少个字符。这张表之外的字段一律拒收。 */
const FIELDS = {
  kind: 16,
  title: 120,
  body: 4000,
  diagnostics: 12000,
  contact: 120,
  version: 32,
  os: 64,
};

/** 反馈的种类：标题前缀和要打的标签。 */
const KINDS = {
  bug: { prefix: "[Bug] ", label: "bug" },
  experience: { prefix: "[体验] ", label: "enhancement" },
};

/** 每个 issue 都带的标签：一眼看出是应用里提交的。 */
const SOURCE_LABEL = "from-app";

const CLIENT_HEADER = "x-yeschoy-client";
const CLIENT_PATTERN = /^desktop\/\d+\.\d+\.\d+[\w.+-]{0,20}$/;
const VERSION_PATTERN = /^\d+\.\d+\.\d+[\w.+-]{0,20}$/;

function reply(status, payload) {
  return new Response(JSON.stringify(payload), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
    },
  });
}

const refuse = (status, code) => reply(status, { ok: false, code });

/** 去掉控制字符（换行和制表符留着），再掐头去尾。 */
function clean(text) {
  // eslint-disable-next-line no-control-regex
  return text.replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, "").trim();
}

/**
 * 写进 issue 之前过一道：
 * - 像密钥的串换成 `<key>`。客户端发来的诊断信息本来就脱过敏，这里是第二道；
 * - `@某人` 中间插一个零宽空格，免得 issue 一开就去提醒无关的人；
 * - 连着三个以上的反引号换掉，免得把我们包在外面的代码块顶破。
 */
export function sanitize(text) {
  return clean(text)
    .replace(/\b(sk|ycg|ghp|gho|github_pat)[-_][A-Za-z0-9_-]{12,}/g, "<key>")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{12,}/gi, "Bearer <key>")
    .replace(/@(?=[A-Za-z0-9])/g, "@\u200b")
    .replace(/`{3,}/g, "'''");
}

/** 校验请求体。通过回整理好的字段，不通过回 `null`。 */
export function parseFeedback(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const fields = {};
  for (const [name, raw] of Object.entries(value)) {
    const limit = FIELDS[name];
    if (limit === undefined || typeof raw !== "string") return null;
    const text = clean(raw);
    if (text.length > limit) return null;
    fields[name] = text;
  }
  if (!Object.hasOwn(KINDS, fields.kind ?? "")) return null;
  if (!fields.title || !fields.body) return null;
  if (!VERSION_PATTERN.test(fields.version ?? "")) return null;
  if (!fields.os) return null;
  return fields;
}

/** 拼出要发给 GitHub 的 issue。 */
export function issueFor(fields) {
  const kind = KINDS[fields.kind];
  const lines = [
    sanitize(fields.body),
    "",
    "---",
    `- 来源：YesChoy 客户端 ${fields.version} · ${sanitize(fields.os)}`,
  ];
  if (fields.contact) lines.push(`- 联系方式：${sanitize(fields.contact)}`);
  if (fields.diagnostics) {
    lines.push(
      "",
      "<details><summary>诊断信息</summary>",
      "",
      "````text",
      sanitize(fields.diagnostics),
      "````",
      "",
      "</details>",
    );
  }
  return {
    title: `${kind.prefix}${sanitize(fields.title)}`,
    body: lines.join("\n"),
    labels: [kind.label, SOURCE_LABEL],
  };
}

/** 限流：同一个来源每分钟几次，加上全站每分钟的总量。没配限流时放行（本地测试）。 */
async function withinLimits(request, env) {
  const source = request.headers.get("cf-connecting-ip") || "unknown";
  const checks = [
    env.PER_SOURCE?.limit({ key: source }),
    env.OVERALL?.limit({ key: "all" }),
  ].filter(Boolean);
  const results = await Promise.all(checks);
  return results.every((result) => result.success);
}

async function createIssue(env, issue) {
  const response = await fetch(
    `https://api.github.com/repos/${env.GITHUB_REPO}/issues`,
    {
      method: "POST",
      headers: {
        authorization: `Bearer ${env.GITHUB_TOKEN}`,
        accept: "application/vnd.github+json",
        "x-github-api-version": "2026-03-10",
        "content-type": "application/json",
        // GitHub 的接口没有 User-Agent 一律拒绝。
        "user-agent": "yeschoy-feedback-worker",
      },
      body: JSON.stringify(issue),
    },
  );
  if (response.status !== 201) {
    // 只记状态码：响应体里可能带着仓库信息，令牌更不能进日志。
    console.error(`github_issue_failed status=${response.status}`);
    return null;
  }
  const created = await response.json();
  return typeof created?.number === "number" &&
    typeof created?.html_url === "string"
    ? { number: created.number, url: created.html_url }
    : null;
}

export default {
  async fetch(request, env) {
    const { pathname } = new URL(request.url);
    if (pathname === "/health" && request.method === "GET")
      return reply(200, { ok: true });
    if (pathname !== "/feedback") return refuse(404, "not_found");
    if (request.method !== "POST") return refuse(405, "method_not_allowed");
    if (!env.GITHUB_TOKEN || !/^[\w.-]+\/[\w.-]+$/.test(env.GITHUB_REPO ?? ""))
      return refuse(503, "not_configured");

    // 只收客户端发来的 JSON。这道门拦不住有心人，拦的是到处乱撞的爬虫和表单。
    if (!CLIENT_PATTERN.test(request.headers.get(CLIENT_HEADER) ?? ""))
      return refuse(403, "client_required");
    if (
      !(request.headers.get("content-type") ?? "").startsWith(
        "application/json",
      )
    )
      return refuse(415, "json_required");
    if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY_BYTES)
      return refuse(413, "too_large");

    const text = await request.text();
    if (new TextEncoder().encode(text).length > MAX_BODY_BYTES)
      return refuse(413, "too_large");
    let fields = null;
    try {
      fields = parseFeedback(JSON.parse(text));
    } catch {
      fields = null;
    }
    if (!fields) return refuse(400, "invalid_request");

    // 校验过了再计数：格式不对的请求不占正常用户的额度。
    if (!(await withinLimits(request, env))) return refuse(429, "rate_limited");

    const created = await createIssue(env, issueFor(fields));
    return created
      ? reply(201, { ok: true, ...created })
      : refuse(502, "github_failed");
  },
};
