// 跑法（仓库根目录）：node --test deploy/feedback-worker/test/
import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it } from "node:test";
import worker, { issueFor, parseFeedback, sanitize } from "../src/index.js";

const realFetch = globalThis.fetch;
/** 发给 GitHub 的请求都记在这里；`answer` 是 GitHub 这一次怎么回。 */
let sent = [];
let answer = () =>
  Response.json(
    { number: 7, html_url: "https://github.com/o/r/issues/7" },
    { status: 201 },
  );

beforeEach(() => {
  sent = [];
  answer = () =>
    Response.json(
      { number: 7, html_url: "https://github.com/o/r/issues/7" },
      { status: 201 },
    );
  globalThis.fetch = async (url, init) => {
    sent.push({ url: String(url), init });
    return answer();
  };
});
afterEach(() => {
  globalThis.fetch = realFetch;
});

const limiter = (success = true) => {
  const calls = [];
  return { calls, limit: async (options) => (calls.push(options), { success }) };
};
const environment = (patch = {}) => ({
  GITHUB_TOKEN: "token-that-must-not-leak",
  GITHUB_REPO: "o/r",
  PER_SOURCE: limiter(),
  OVERALL: limiter(),
  ...patch,
});
const feedback = (patch = {}) => ({
  kind: "bug",
  title: "连不上站点",
  body: "点了连接没反应。",
  version: "0.5.12",
  os: "windows x86_64",
  ...patch,
});
const post = (body, { headers = {}, path = "/feedback", method = "POST" } = {}) =>
  new Request(`https://feedback.example${path}`, {
    method,
    headers: {
      "content-type": "application/json",
      "x-yeschoy-client": "desktop/0.5.12",
      "cf-connecting-ip": "203.0.113.9",
      ...headers,
    },
    body: method === "GET" ? undefined : JSON.stringify(body),
  });
const run = async (request, env = environment()) => {
  const response = await worker.fetch(request, env);
  return { status: response.status, json: await response.json() };
};

describe("提交反馈", () => {
  it("收到合规的反馈：在配置的仓库里开一个 issue，回 issue 号和网址", async () => {
    const { status, json } = await run(
      post(feedback({ diagnostics: "bridge stage=started", contact: "wx: abc" })),
    );
    assert.equal(status, 201);
    assert.deepEqual(json, {
      ok: true,
      number: 7,
      url: "https://github.com/o/r/issues/7",
    });

    assert.equal(sent.length, 1);
    const [{ url, init }] = sent;
    assert.equal(url, "https://api.github.com/repos/o/r/issues");
    assert.equal(init.method, "POST");
    assert.equal(init.headers.authorization, "Bearer token-that-must-not-leak");
    assert.equal(init.headers.accept, "application/vnd.github+json");
    assert.ok(init.headers["user-agent"]);
    const issue = JSON.parse(init.body);
    assert.equal(issue.title, "[Bug] 连不上站点");
    assert.deepEqual(issue.labels, ["bug", "from-app"]);
    assert.match(issue.body, /^点了连接没反应。/);
    assert.match(issue.body, /YesChoy 客户端 0\.5\.12 · windows x86_64/);
    assert.match(issue.body, /联系方式：wx: abc/);
    assert.match(issue.body, /````text\nbridge stage=started\n````/);
  });

  it("体验建议用另一个前缀和标签；没带诊断信息和联系方式就不写那两段", async () => {
    await run(post(feedback({ kind: "experience" })));
    const issue = JSON.parse(sent[0].init.body);
    assert.equal(issue.title, "[体验] 连不上站点");
    assert.deepEqual(issue.labels, ["enhancement", "from-app"]);
    assert.doesNotMatch(issue.body, /诊断信息|联系方式/);
  });

  it("GitHub 没开成：回 502，令牌不出现在回复里", async () => {
    answer = () => Response.json({ message: "Bad credentials" }, { status: 401 });
    const { status, json } = await run(post(feedback()));
    assert.equal(status, 502);
    assert.deepEqual(json, { ok: false, code: "github_failed" });
    assert.doesNotMatch(JSON.stringify(json), /token-that-must-not-leak/);
  });
});

describe("不合规的请求在到 GitHub 之前就拦下", () => {
  const cases = [
    ["多了没约定的字段", feedback({ extra: "x" })],
    ["没写标题", feedback({ title: "  " })],
    ["没写内容", feedback({ body: "" })],
    ["种类不认识", feedback({ kind: "spam" })],
    ["版本号不像版本号", feedback({ version: "latest" })],
    ["标题太长", feedback({ title: "长".repeat(121) })],
    ["字段不是字符串", feedback({ body: ["a"] })],
    ["整个不是对象", ["bug"]],
  ];
  for (const [name, body] of cases) {
    it(name, async () => {
      const env = environment();
      const { status, json } = await run(post(body), env);
      assert.equal(status, 400);
      assert.equal(json.code, "invalid_request");
      assert.equal(sent.length, 0);
      // 格式不对的请求不占限流的额度。
      assert.equal(env.PER_SOURCE.calls.length, 0);
    });
  }

  it("路径、方法、来源、格式、大小各有各的拒绝", async () => {
    const expect = async (request, status, code, env) => {
      const result = await run(request, env);
      assert.deepEqual([result.status, result.json.code], [status, code]);
    };
    await expect(post(feedback(), { path: "/" }), 404, "not_found");
    await expect(post(null, { method: "GET" }), 405, "method_not_allowed");
    await expect(
      post(feedback(), { headers: { "x-yeschoy-client": "curl/8" } }),
      403,
      "client_required",
    );
    await expect(
      post(feedback(), { headers: { "content-type": "text/plain" } }),
      415,
      "json_required",
    );
    await expect(
      post(feedback({ diagnostics: "x".repeat(12000), body: "长".repeat(4000) + "!" })),
      400,
      "invalid_request",
    );
    await expect(
      post({ ...feedback(), diagnostics: "诊".repeat(11000) }),
      413,
      "too_large",
    );
    await expect(
      post(feedback()),
      503,
      "not_configured",
      environment({ GITHUB_TOKEN: "" }),
    );
    assert.equal(sent.length, 0);
  });

  it("同一个来源提交太快：回 429，不去开 issue", async () => {
    const env = environment({ PER_SOURCE: limiter(false) });
    const { status, json } = await run(post(feedback()), env);
    assert.equal(status, 429);
    assert.equal(json.code, "rate_limited");
    assert.deepEqual(env.PER_SOURCE.calls, [{ key: "203.0.113.9" }]);
    assert.equal(sent.length, 0);
  });

  it("健康检查不需要任何头", async () => {
    const { status, json } = await run(
      new Request("https://feedback.example/health"),
    );
    assert.deepEqual([status, json], [200, { ok: true }]);
  });
});

describe("写进 issue 之前的清理", () => {
  it("像密钥的串换掉，@某人 不会真的提醒到人，代码块顶不破", () => {
    assert.equal(
      sanitize("key sk-abcdefghijklmnop1234 and ycg-0123456789abcdef"),
      "key <key> and <key>",
    );
    assert.equal(
      sanitize("Authorization: Bearer abcdefghijklmnopqrstuvwxyz"),
      "Authorization: Bearer <key>",
    );
    assert.equal(sanitize("ping @someone"), "ping @\u200bsomeone");
    assert.equal(sanitize("a ```` b"), "a ''' b");
    assert.equal(sanitize("  line1\nline2\u0007  "), "line1\nline2");
  });

  it("issue 正文里的每一段用户内容都过了清理", () => {
    const issue = issueFor(
      parseFeedback(
        feedback({
          title: "@admin 看这里",
          body: "我的密钥是 sk-abcdefghijklmnop1234",
          diagnostics: "```\n@root",
          contact: "@me",
        }),
      ),
    );
    assert.equal(issue.title, "[Bug] @\u200badmin 看这里");
    assert.doesNotMatch(issue.body, /sk-abcdefghijklmnop1234/);
    assert.doesNotMatch(issue.body, /@(admin|root|me)\b/);
    // 包诊断信息的四个反引号只有我们自己的那一对。
    assert.equal(issue.body.match(/````/g).length, 2);
  });
});
