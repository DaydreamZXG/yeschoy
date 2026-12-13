import { readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import postcss from "postcss";
import { describe, expect, it } from "vitest";

/**
 * 样式表的两条守卫。
 *
 * 1. 全局类名不超过 3 个字符的，是历史遗留（`.go`、`.pa`、`.cd`……）：搜不到、
 *    容易撞名。类名又是测试的查询依据，改名就是改行为，所以不去动已有的，
 *    只拦新增。清单只减不增：删掉一个类名，就把它从清单里划掉。
 * 2. `kaifan.css` 只放 `@import`，顺序就是层叠顺序；`styles/` 下的文件一份都不能
 *    漏掉（漏了的那份不会报错，只是样式悄悄没了）。
 */
const KAIFAN = resolve(process.cwd(), "apps/desktop/ui/kaifan");

const SHORT_CLASSES =
  `a alt app ask b b2 bad bar bc big bk bp br bx c cd chk cl cn cnp cta d
db df dh dot dr drw fb fl ft go go2 grp hop hot in inp jn kv kv1 lbl lnk
mdl mid mk n na new now nt nw nws o2 off ok on op oth pa pet pf pg rin
row rw sb seg set sl sm sp sr sv tag tg tl top txs ui vd vds vh wc web
who x`.split(/\s+/);

const imported = [
  ...readFileSync(join(KAIFAN, "kaifan.css"), "utf8").matchAll(
    /@import\s+"\.\/styles\/([\w.-]+\.css)"\s*;/g,
  ),
].map((match) => match[1]);

/** 样式表里出现过的、不超过 3 个字符的类名（动画关键帧里的百分比不算）。 */
function shortClasses(sheets: string[]): string[] {
  const names = new Set<string>();
  for (const sheet of sheets)
    postcss.parse(sheet).walkRules((rule) => {
      const parent = rule.parent;
      if (
        parent?.type === "atrule" &&
        /keyframes$/.test((parent as postcss.AtRule).name)
      )
        return;
      for (const match of rule.selector.matchAll(/\.(-?[_a-zA-Z][\w-]*)/g))
        if (match[1].length <= 3) names.add(match[1]);
    });
  return [...names].sort();
}

describe("样式表", () => {
  it("短类名（不超过 3 个字符）只减不增", () => {
    const found = shortClasses(
      imported.map((name) =>
        readFileSync(join(KAIFAN, "styles", name), "utf8"),
      ),
    );
    const added = found.filter((name) => !SHORT_CLASSES.includes(name));
    const gone = SHORT_CLASSES.filter((name) => !found.includes(name));
    expect(added, "新增了短类名：换一个更长、搜得到的名字").toEqual([]);
    expect(gone, "这些短类名已经没有了：把它们从 SHORT_CLASSES 里划掉").toEqual(
      [],
    );
  });

  it("kaifan.css 把 styles/ 下的文件全部、各一次地 import 进来", () => {
    const files = readdirSync(join(KAIFAN, "styles")).filter((name) =>
      name.endsWith(".css"),
    );
    expect([...imported].sort()).toEqual(files.sort());
  });

  it("这个扫描自己抓得到该抓的东西", () => {
    expect(
      shortClasses([
        ".go:hover, .long-name .x { color: red }",
        "@keyframes hop { 0% { opacity: 0 } }",
        ".b2.big > .cnp:not(.on) {}",
      ]),
    ).toEqual(["b2", "big", "cnp", "go", "on", "x"]);
  });
});
