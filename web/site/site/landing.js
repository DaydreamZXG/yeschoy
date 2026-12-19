(() => {
  const ROSTER = [
    ["cla", "Claude", "橘子", "#ff9a4d", "别急，你把事说清楚，剩下的我来收尾。", ["……正看到精彩的地方，有事直说。", "你说得对……但代码我还是得再看一眼。", "行了行了，知道你手痒。"]],
    ["gpt", "GPT", "阿青", "#36d68a", "啥活都能接，稳着呢。", ["在呢，刚泡好茶，说吧。", "戳我干嘛，又卡壳了？", "放心，我不嫌你问题多。"]],
    ["gem", "Gemini", "小星", "#b58cff", "眼睛借我，图和长文都交给我扫！", ["诶哟，被你逮着了！", "扔张图或者甩篇长文过来，秒看懂。", "再戳我就真要抢着干活了哦。"]],
    ["grk", "Grok", "小黑", "#e6e9f0", "就这？行吧，看我的。", ["手挺闲啊，没活干了？", "外头刚出啥新鲜事，问我就对了。", "行了，算我陪你唠两句。"]],
    ["ds", "DeepSeek", "小鲸", "#4fb8ff", "吃饱喝足，这就开工！", ["刚端起碗呢，测完记得喊我。", "便宜归便宜，活可一点不含糊！", "别戳了别戳了，汤要洒啦！"]],
    ["qw", "Qwen", "千问", "#9b6bff", "想不通的、查不到的，都丢给我！", ["干嘛戳我，是想到新点子了？", "等等，顺着这个我又想到三个路子！", "对了，鲸鱼干嘛老惦记着干饭呀？"]],
    ["kimi", "Kimi", "月月", "#5aa2ff", "……两百万字？放桌角吧，我醒了就看。", ["……嗯？到点了？", "再眯五分钟，就五分钟……", "翻完最后两页就睡。"]],
    ["glm", "GLM", "小谱", "#3b6bff", "放心交给我，这波奔着满分去。", ["别闹，这行逻辑正对到关键处呢。", "喏，顺手帮你圈出两个小坑。", "下次评比第一肯定还是我。"]],
    ["dou", "豆包", "豆包", "#ff9ec4", "说句大白话：这事包我身上。", ["哎，在呢在呢！", "老实交代，刚才在摸鱼，现在立刻开工。", "聊正事唠闲嗑都行，我接得住。"]],
  ];

  const list = document.querySelector("[data-roster]");
  if (list) {
    for (const [id, brand, name, color, quote, pokes] of ROSTER) {
      const item = document.createElement("li");
      item.style.setProperty("--c", color);
      const button = document.createElement("button");
      button.type = "button";
      button.setAttribute("aria-label", `${name}（${brand}）`);
      const img = document.createElement("img");
      img.src = `/site/roster/${id}.webp`;
      img.alt = "";
      img.loading = "lazy";
      img.width = 480;
      img.height = 720;
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.innerHTML = `<b></b><small></small>`;
      tag.querySelector("b").textContent = name;
      tag.querySelector("small").textContent = brand;
      const line = document.createElement("q");
      line.textContent = quote;
      line.setAttribute("aria-live", "polite");
      let turn = 0;
      button.addEventListener("click", () => {
        line.textContent = pokes[turn % pokes.length];
        turn += 1;
        item.classList.remove("poked");
        void item.offsetWidth;
        item.classList.add("poked");
      });
      button.append(img, tag, line);
      item.append(button);
      list.append(item);
    }
  }

  const ua = navigator.userAgent || "";
  const platform = /iPhone|iPad|Android/i.test(ua) ? null : /Mac/i.test(ua) ? "mac" : /Windows/i.test(ua) ? "windows" : /Linux|X11/i.test(ua) ? "linux" : null;
  if (platform === "mac" || platform === "linux") {
    const main = document.querySelector(".btn-main");
    const alt = document.querySelector(".btn-alt");
    if (main && alt) {
      main.href = `/dl/${platform}`;
      main.dataset.dl = platform;
      main.querySelector("[data-dl-label]").textContent = platform === "mac" ? "下载 Mac 版" : "下载 Linux 版";
      alt.href = "/dl/windows";
      alt.dataset.dl = "windows";
      alt.textContent = "下载 Windows 版";
    }
  }
  if (platform) {
    document.querySelector(`.dl-card[data-dl="${platform}"]`)?.classList.add("is-mine");
  }

  const mb = (bytes) => `${Math.round(bytes / 1048576)} MB`;
  fetch("/api/latest", { headers: { Accept: "application/json" } })
    .then((response) => (response.ok ? response.json() : null))
    .then((release) => {
      if (!release?.version) return;
      for (const node of document.querySelectorAll("[data-version]")) {
        node.textContent = `v${release.version}`;
      }
      const line = document.querySelector("[data-release-line]");
      if (line) {
        const day = release.publishedAt ? new Date(release.publishedAt).toLocaleDateString("zh-CN") : "";
        line.textContent = `最新版 v${release.version}${day ? `，${day} 发布` : ""}。从 GitHub 下载。`;
      }
      for (const [key, info] of Object.entries(release.installers || {})) {
        const node = document.querySelector(`[data-size="${key}"]`);
        if (node && info.size) node.textContent += ` · ${mb(info.size)}`;
      }
    })
    .catch(() => {});

  const counters = document.querySelectorAll("[data-downloads]");
  if (counters.length) {
    fetch("/api/downloads", { headers: { Accept: "application/json" } })
      .then((response) => (response.ok ? response.json() : null))
      .then((stats) => {
        const total = stats?.total;
        if (!Number.isSafeInteger(total) || total <= 0) return;
        for (const node of counters) {
          node.textContent = `已累计下载 ${total.toLocaleString("zh-CN")} 次`;
          node.hidden = false;
        }
      })
      .catch(() => {});
  }

  // 更新日志：/api/changelog 只有纯文字块（服务器已去掉所有 HTML），这里一律用 textContent 摆。
  const KINDS = new Set(["h1", "h2", "h3", "p", "quote", "li", "pre"]);
  const STYLES = { b: "strong", code: "code" };
  const isRuns = (runs) =>
    Array.isArray(runs) &&
    runs.every((run) => Array.isArray(run) && run.length === 2 && typeof run[1] === "string" && (run[0] === "" || run[0] in STYLES));
  const releasesOf = (data) =>
    (Array.isArray(data?.releases) ? data.releases : []).filter(
      (release) =>
        typeof release?.version === "string" &&
        /^\d+\.\d+\.\d+$/.test(release.version) &&
        Array.isArray(release.blocks) &&
        release.blocks.every((block) => KINDS.has(block?.kind) && isRuns(block.runs)),
    );
  const releasePage = (release) =>
    typeof release.url === "string" && release.url.startsWith("https://github.com/DaydreamZXG/yeschoy/releases/tag/")
      ? release.url
      : "https://github.com/DaydreamZXG/yeschoy/releases";
  const dayOf = (release) => {
    const day = release.publishedAt ? new Date(release.publishedAt) : null;
    return day && !Number.isNaN(day.getTime()) ? day.toLocaleDateString("zh-CN") : "";
  };
  const fillRuns = (node, runs) => {
    for (const [style, text] of runs) {
      if (!style) {
        node.append(text);
        continue;
      }
      const inline = document.createElement(STYLES[style]);
      inline.textContent = text;
      node.append(inline);
    }
    return node;
  };
  const textOf = (runs) => runs.map((run) => run[1]).join("");
  const element = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  };
  // 速览：长文版取开头的列表要点，只有一句话的取第一段。
  const highlights = (release) => {
    const items = release.blocks.filter((block) => block.kind === "li").slice(0, 5);
    return items.length ? items : release.blocks.filter((block) => block.kind === "p").slice(0, 2);
  };

  const renderBlocks = (body, blocks) => {
    let list = null;
    for (const block of blocks) {
      // h1 是「YesChoy vX.Y.Z」，和版本标题重复
      if (block.kind === "h1") continue;
      if (block.kind === "li") {
        if (!list) list = body.appendChild(element("ul"));
        list.append(fillRuns(element("li"), block.runs));
        continue;
      }
      list = null;
      const tag = { h2: "h3", h3: "h4", p: "p", quote: "p", pre: "pre" }[block.kind];
      body.append(fillRuns(element(tag, block.kind === "quote" ? "release-quote" : ""), block.runs));
    }
  };

  const whatsNew = document.querySelector("[data-whatsnew]");
  const changelogRoot = document.querySelector("[data-changelog]");
  if (whatsNew || changelogRoot) {
    fetch("/api/changelog", { headers: { Accept: "application/json" } })
      .then((response) => (response.ok ? response.json() : null))
      .then((data) => {
        const releases = releasesOf(data);
        if (whatsNew && releases.length) {
          const latest = releases[0];
          const day = dayOf(latest);
          whatsNew.querySelector("[data-whatsnew-title]").textContent = `v${latest.version} 更新了什么${day ? `（${day}）` : ""}`;
          const list = whatsNew.querySelector("[data-whatsnew-list]");
          for (const block of highlights(latest)) list.append(fillRuns(element("li"), block.runs));
          if (list.childElementCount) whatsNew.hidden = false;
        }
        if (changelogRoot) {
          if (!releases.length) throw new Error("empty");
          changelogRoot.replaceChildren();
          releases.forEach((release, index) => {
            const article = element("details", "release");
            article.open = index === 0;
            const summary = article.appendChild(element("summary"));
            summary.append(element("strong", "", `v${release.version}`));
            const day = dayOf(release);
            if (day) summary.append(element("time", "", day));
            if (index === 0) summary.append(element("span", "release-badge", "最新"));
            const lead = highlights(release)[0];
            if (index !== 0 && lead) summary.append(element("span", "release-lead", textOf(lead.runs)));
            const body = article.appendChild(element("div", "release-body"));
            renderBlocks(body, release.blocks);
            const more = element("a", "release-link", "在 GitHub 上查看这一版");
            more.href = releasePage(release);
            more.rel = "noopener";
            body.append(more);
            changelogRoot.append(article);
          });
        }
      })
      .catch(() => {
        if (changelogRoot) changelogRoot.querySelector("[data-changelog-status]")?.replaceChildren("暂时读不到更新日志，可以先去 GitHub 看全部版本。");
      });
  }
})();
