/**
 * 前端调原生命令的唯一入口：全前端只有这一个文件认得 `@tauri-apps/api/core`。
 *
 * 为什么要多这一层：
 * - 界面组件不该知道命令名和参数形状，它们调 `ipc/desktop.ts` 里的具名函数；
 *   领域模块（account、configuration 等）带着自己的严格解码器，也从这里拿 invoke。
 * - `ipc/boundary.test.ts` 守着这条边界：别的文件再 import 原生 core，测试就红。
 * - 测试照旧 `vi.mock("@tauri-apps/api/core")`：这里只是原样转出，mock 对所有
 *   经过这里的调用同样生效。
 */
export { invoke } from "@tauri-apps/api/core";
