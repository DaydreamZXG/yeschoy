import { forwardRef, useEffect, useImperativeHandle, useRef } from "react";
import { prefersCalm } from "../platform/sound/sound";
import { currentPalette } from "../platform/theme/theme";

export interface FxHandle {
  sparks: (x: number, y: number, color: string, count: number) => void;
}

interface Spark {
  x: number;
  y: number;
  vx: number;
  vy: number;
  life: number;
  color: string;
  r: number;
  square: boolean;
  rot: number;
}

// 星尘只是氛围，30 帧足够；火花还在飞时按满帧画。
const DUST_FRAME_MS = 33;
const SPRITE = 64;

/**
 * 画面最上面那层：飘着的星尘、点击时的火花，以及跟着鼠标的轻微视差
 * （写进竖幅那一层的 --mx / --my）。关了动效的人这一层什么都不画。
 *
 * 这一层以前每帧都在跑、每帧都改舞台根节点上的变量，整页样式跟着重算，
 * 空闲时也一直吃 CPU/GPU。现在只在有东西要动时才跑：
 * 窗口藏起来或者没在前台时停，视差停稳、火花落完、不在首页时也停。
 */
export const Fx = forwardRef<FxHandle, { stage: () => HTMLElement | null }>(
  function Fx({ stage }, ref) {
    const canvas = useRef<HTMLCanvasElement>(null);
    const sparks = useRef<Spark[]>([]);
    const stageRef = useRef(stage);
    stageRef.current = stage;
    const kick = useRef<() => void>(() => {});

    useImperativeHandle(ref, () => ({
      sparks(x, y, color, count) {
        if (prefersCalm()) return;
        for (let i = 0; i < count; i++) {
          const angle = Math.random() * 6.283;
          const speed = 80 + Math.random() * 380;
          sparks.current.push({
            x,
            y,
            vx: Math.cos(angle) * speed,
            vy: Math.sin(angle) * speed - 60,
            life: 1,
            color,
            r: 1.2 + Math.random() * 3,
            square: Math.random() < 0.5,
            rot: Math.random() * 6,
          });
        }
        kick.current();
      },
    }));

    useEffect(() => {
      const node = canvas.current;
      const context = node?.getContext("2d");
      if (!node || !context || prefersCalm()) return;
      let width = 0;
      let height = 0;
      const size = () => {
        const ratio = Math.min(window.devicePixelRatio || 1, 1.5);
        width = window.innerWidth;
        height = window.innerHeight;
        node.width = width * ratio;
        node.height = height * ratio;
        context.setTransform(ratio, 0, 0, ratio, 0, 0);
        dirty = true;
        start();
      };

      // 一颗星尘的光晕只画一次，之后每帧贴图，不再每帧新建渐变。
      const glowSprite = (rgb: string) => {
        const sprite = document.createElement("canvas");
        sprite.width = SPRITE;
        sprite.height = SPRITE;
        const spriteContext = sprite.getContext("2d");
        if (spriteContext) {
          const half = SPRITE / 2;
          const glow = spriteContext.createRadialGradient(
            half,
            half,
            0,
            half,
            half,
            half,
          );
          glow.addColorStop(0, `rgba(${rgb},1)`);
          glow.addColorStop(1, `rgba(${rgb},0)`);
          spriteContext.fillStyle = glow;
          spriteContext.fillRect(0, 0, SPRITE, SPRITE);
        }
        return sprite;
      };
      // 浅色底上那种近白的星尘看不见，换成淡蓝灰。
      const sprites = {
        dark: glowSprite("214,238,255"),
        light: glowSprite("110,142,210"),
      };

      let targetX = 0;
      let targetY = 0;
      let x = 0;
      let y = 0;
      let writtenX = "";
      let writtenY = "";
      let frame = 0;
      let running = false;
      let dirty = false;
      let last = 0;
      let lastDust = 0;

      const dust = Array.from({ length: 34 }, () => ({
        x: Math.random(),
        y: Math.random(),
        r: 0.8 + Math.random() * Math.random() * 3,
        v: 0.008 + Math.random() * 0.02,
        p: Math.random() * 6.28,
        s: 0.6 + Math.random() * 1.2,
      }));

      const awake = () => !document.hidden && document.hasFocus();
      const dustWanted = () =>
        awake() && stageRef.current()?.getAttribute("data-phase") === "home";

      const writeParallax = () => {
        const nextX = x.toFixed(3);
        const nextY = y.toFixed(3);
        if (nextX === writtenX && nextY === writtenY) return;
        // 只写在竖幅那一层：只有它和它里面的立绘用得到，别的节点不用跟着重算样式。
        const target = stageRef.current()?.querySelector<HTMLElement>(".rin");
        if (!target) return;
        writtenX = nextX;
        writtenY = nextY;
        target.style.setProperty("--mx", nextX);
        target.style.setProperty("--my", nextY);
      };

      const drawDust = (dt: number) => {
        const palette = currentPalette();
        const sprite = sprites[palette];
        const strength = palette === "light" ? 0.6 : 1;
        for (const mote of dust) {
          mote.y -= mote.v * dt;
          mote.p += dt * mote.s;
          if (mote.y < -0.05) {
            mote.y = 1.05;
            mote.x = Math.random();
          }
          const px = (mote.x + Math.sin(mote.p) * 0.006) * width;
          const py = mote.y * height;
          const radius = mote.r * 2.2;
          context.globalAlpha =
            (0.2 + 0.5 * Math.sin(mote.p * 1.7) ** 2) * strength;
          context.drawImage(
            sprite,
            px - radius,
            py - radius,
            radius * 2,
            radius * 2,
          );
        }
        context.globalAlpha = 1;
      };

      const drawSparks = (dt: number) => {
        context.globalCompositeOperation = "lighter";
        sparks.current = sparks.current.filter((spark) => spark.life > 0);
        for (const spark of sparks.current) {
          spark.life -= dt * 1.1;
          spark.x += spark.vx * dt;
          spark.y += spark.vy * dt;
          spark.vy += 300 * dt;
          spark.vx *= 0.985;
          spark.rot += dt * 6;
          context.globalAlpha = Math.max(0, spark.life);
          context.fillStyle = spark.color;
          if (spark.square) {
            context.save();
            context.translate(spark.x, spark.y);
            context.rotate(spark.rot);
            context.fillRect(
              -spark.r * 1.6,
              -spark.r * 0.5,
              spark.r * 3.2,
              spark.r,
            );
            context.restore();
          } else {
            context.beginPath();
            context.arc(
              spark.x,
              spark.y,
              spark.r * (0.4 + spark.life),
              0,
              6.283,
            );
            context.fill();
          }
        }
        context.globalAlpha = 1;
        context.globalCompositeOperation = "source-over";
      };

      const draw = (now: number) => {
        const dt = Math.min(0.05, (now - last) / 1000);
        last = now;
        // 按时间缓动，帧率变了手感不变（原来是每帧逼近 4%）。
        const ease = 1 - Math.pow(0.96, dt * 60);
        x += (targetX - x) * ease;
        y += (targetY - y) * ease;
        writeParallax();
        const settled =
          Math.abs(targetX - x) < 0.001 && Math.abs(targetY - y) < 0.001;
        const flying = sparks.current.length > 0;
        const withDust = dustWanted();
        const dustDue = withDust && now - lastDust >= DUST_FRAME_MS;

        if (flying || dustDue || dirty) {
          const dustDt = Math.min(0.05, (now - (lastDust || now)) / 1000);
          context.clearRect(0, 0, width, height);
          if (withDust) {
            drawDust(dustDue ? dustDt : 0);
            if (dustDue) lastDust = now;
          }
          if (flying) drawSparks(dt);
          dirty = flying;
        }

        if (!awake() || (settled && !flying && !withDust)) {
          running = false;
          // 停下来时把画面留干净：火花落完了，星尘只在首页、而且窗口在前台时才有。
          if (!withDust) context.clearRect(0, 0, width, height);
          return;
        }
        frame = requestAnimationFrame(draw);
      };

      const start = () => {
        if (running || document.hidden) return;
        running = true;
        last = performance.now();
        lastDust = 0;
        frame = requestAnimationFrame(draw);
      };
      kick.current = start;

      const move = (event: PointerEvent) => {
        targetX = (event.clientX / window.innerWidth) * 2 - 1;
        targetY = (event.clientY / window.innerHeight) * 2 - 1;
        start();
      };
      const wake = () => {
        dirty = true;
        start();
      };

      size();
      window.addEventListener("resize", size);
      window.addEventListener("pointermove", move);
      window.addEventListener("focus", wake);
      window.addEventListener("blur", wake);
      document.addEventListener("visibilitychange", wake);
      // 进出首页时舞台换 data-phase：星尘该出来或者该收起来了。
      const root = stageRef.current();
      const watcher =
        root && typeof MutationObserver !== "undefined"
          ? new MutationObserver(wake)
          : null;
      if (root && watcher)
        watcher.observe(root, {
          attributes: true,
          attributeFilter: ["data-phase"],
        });
      start();
      return () => {
        kick.current = () => {};
        cancelAnimationFrame(frame);
        watcher?.disconnect();
        window.removeEventListener("resize", size);
        window.removeEventListener("pointermove", move);
        window.removeEventListener("focus", wake);
        window.removeEventListener("blur", wake);
        document.removeEventListener("visibilitychange", wake);
      };
    }, []);

    return <canvas id="fx" ref={canvas} aria-hidden="true" />;
  },
);
