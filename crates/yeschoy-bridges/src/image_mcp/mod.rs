//! 内置生图 MCP 服务器（stdio JSON-RPC 2.0）。
//!
//! 作为主程序的一个无界面子命令（`<yeschoy> image-mcp`）被 Claude Code、Codex、
//! Cursor、Claude Desktop、OpenCode 等工具按需拉起：
//! - 每次调用时现从系统钥匙串读取 `image_mcp_credentials`，界面切换模型/站点后无需重开 AI 工具；
//! - 绝不把站点密钥写进配置文件，也不把密钥输出到 stdout 或工具返回里；
//! - 统一承接 OpenAI Images（同步）与 new-api / Midjourney（异步任务）两类协议。

mod files;
mod mj_async;
mod openai_images;

use std::{
    env,
    ffi::OsStr,
    io::{self, BufRead, BufReader, Write},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::Client;
use serde_json::{json, Value};

use crate::{net_route::StationRoute, CLIENT_VERSION};
use yeschoy_credentials::image_mcp_credentials::{
    self, ImageMcpCredential, ImageModelCredential, ImageProtocol,
};

use self::{
    files::{
        download_image_bytes, read_reference_image, resolve_output_path, sniff_image_type,
        write_image_atomic,
    },
    mj_async::{MjButton, MjPollOutcome, DEFAULT_WAIT_SECS, MAX_WAIT_SECS},
    openai_images::{OpenAiEditRequest, OpenAiGenerateRequest},
};

pub const SUBCOMMAND: &str = "image-mcp";
const SERVER_NAME: &str = "yeschoy-image";
const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_INLINE_IMAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_REFERENCE_IMAGES: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// `main.rs` 入口拦截：参数形如 `<exe> image-mcp` 时直接跑无界面 MCP stdio 服务。
pub fn image_mcp_exit_code() -> Option<i32> {
    let mut args = env::args_os();
    let _exe = args.next();
    if args.next().as_deref() != Some(OsStr::new(SUBCOMMAND)) || args.next().is_some() {
        return None;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return Some(70),
    };
    let code = runtime.block_on(async {
        let client = match build_station_client() {
            Ok(client) => client,
            Err(_) => return 70,
        };
        let stdin = io::stdin();
        let stdout = io::stdout();
        let reader = BufReader::new(stdin.lock());
        let mut writer = stdout.lock();
        let ctx = ServerContext {
            client,
            poll_interval: Duration::from_secs(2),
            credential_loader: Box::new(load_os_credential),
        };
        match serve_stdio(reader, &mut writer, &ctx).await {
            Ok(()) => 0,
            Err(_) => 71,
        }
    });
    Some(code)
}

fn load_os_credential() -> Result<ImageMcpCredential, String> {
    match image_mcp_credentials::load() {
        Ok(Some(cred)) => Ok(cred),
        Ok(None) => Err(
            "YesChoy image generation is not configured yet. Open YesChoy and connect image generation first."
                .to_owned(),
        ),
        Err(_) => Err(
            "Unable to read YesChoy image credentials from the system keychain. Reconnect image generation in YesChoy."
                .to_owned(),
        ),
    }
}

fn build_station_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .station_route(CONNECT_TIMEOUT)
        .user_agent(format!("YesChoy-ImageMCP/{CLIENT_VERSION}"))
        .build()
}

type CredentialLoader = Box<dyn Fn() -> Result<ImageMcpCredential, String> + Send + Sync>;

struct ServerContext {
    client: Client,
    poll_interval: Duration,
    credential_loader: CredentialLoader,
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> Result<(), ()> {
    let mut line = serde_json::to_string(value).map_err(|_| ())?;
    line.push('\n');
    writer.write_all(line.as_bytes()).map_err(|_| ())?;
    writer.flush().map_err(|_| ())
}

async fn serve_stdio<R: BufRead, W: Write>(
    mut reader: R,
    writer: &mut W,
    ctx: &ServerContext,
) -> Result<(), ()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line).map_err(|_| ())?;
        if bytes == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "Parse error" }
                });
                write_json_line(writer, &err)?;
                continue;
            }
        };
        if let Some(reply) = handle_message(&message, writer, ctx).await? {
            write_json_line(writer, &reply)?;
        }
    }
}

async fn handle_message<W: Write>(
    message: &Value,
    writer: &mut W,
    ctx: &ServerContext,
) -> Result<Option<Value>, ()> {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Ok(None);
    };
    let id = message.get("id").cloned();
    // Notification (no `id`) expects no response.
    let Some(id) = id else {
        return Ok(None);
    };
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

    let response = match method {
        "initialize" => {
            let client_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": client_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": CLIENT_VERSION
                    }
                }
            })
        }
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        }),
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let progress_token = params.pointer("/_meta/progressToken").cloned();
            let call_result =
                dispatch_tool_call(tool_name, &arguments, progress_token.as_ref(), writer, ctx)
                    .await;
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": call_result
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {method}")
            }
        }),
    };
    Ok(Some(response))
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_image_models",
            "description": "List the relay station image generation models configured in YesChoy, including the default model and each model's protocol (openai_images or mj_async).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "generate_image",
            "description": "Generate an image using the configured YesChoy relay station (supports OpenAI Images API and Midjourney async tasks) and save it to disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Text description of the image to generate." },
                    "model": { "type": "string", "description": "Optional model ID. Omit to use the default model chosen in YesChoy." },
                    "size": { "type": "string", "description": "Optional image size for OpenAI Images models, e.g. '1024x1024', '1536x1024', '1024x1536', or 'auto'." },
                    "aspect_ratio": { "type": "string", "description": "Optional aspect ratio for Midjourney models, e.g. '16:9', '1:1', '3:4'." },
                    "quality": { "type": "string", "description": "Optional quality setting for OpenAI Images models, e.g. 'low', 'medium', 'high', 'auto'." },
                    "n": { "type": "integer", "minimum": 1, "maximum": 4, "description": "Optional number of images (1-4) for OpenAI Images models." },
                    "background": { "type": "string", "description": "Optional background for GPT Image models ('transparent', 'opaque', 'auto')." },
                    "output_format": { "type": "string", "description": "Optional format for GPT Image models ('png', 'jpeg', 'webp')." },
                    "output_path": { "type": "string", "description": "Optional local file path or directory where the generated image will be saved." },
                    "wait_seconds": { "type": "integer", "minimum": 5, "maximum": 180, "description": "Optional max seconds to wait for async Midjourney tasks before returning task_id." }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "edit_image",
            "description": "Edit or generate an image using one or more local reference images via OpenAI /v1/images/edits or Midjourney image-to-image.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Editing instructions or target image prompt." },
                    "images": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": 4,
                        "description": "Local file paths to 1-4 reference images (PNG, JPEG, WEBP, GIF, max 20 MiB each)."
                    },
                    "mask": { "type": "string", "description": "Optional local path to a PNG mask image (OpenAI Images edits)." },
                    "model": { "type": "string", "description": "Optional model ID. Omit to use the default model." },
                    "size": { "type": "string", "description": "Optional output size for OpenAI Images models." },
                    "aspect_ratio": { "type": "string", "description": "Optional aspect ratio for Midjourney models." },
                    "quality": { "type": "string", "description": "Optional quality setting for OpenAI Images models." },
                    "n": { "type": "integer", "minimum": 1, "maximum": 4, "description": "Optional number of output images (1-4)." },
                    "output_path": { "type": "string", "description": "Optional local file path or directory for saving the output image." },
                    "wait_seconds": { "type": "integer", "minimum": 5, "maximum": 180, "description": "Optional max wait seconds for async Midjourney tasks." }
                },
                "required": ["prompt", "images"]
            }
        },
        {
            "name": "get_image_task",
            "description": "Poll a previously submitted Midjourney async image task by task_id and save the image to disk once completed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "The task ID returned by generate_image, edit_image, or mj_action." },
                    "model": { "type": "string", "description": "Optional Midjourney model ID used when submitting the task." },
                    "output_path": { "type": "string", "description": "Optional local file path or directory for saving the finished image." },
                    "wait_seconds": { "type": "integer", "minimum": 5, "maximum": 180, "description": "Optional max seconds to wait before returning current progress." }
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "mj_action",
            "description": "Run a Midjourney button action (such as U1-U4 upscale, V1-V4 variation, or Reroll) on a completed task and save the resulting image.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "The completed Midjourney task ID." },
                    "custom_id": { "type": "string", "description": "The button customId returned by the completed task." },
                    "model": { "type": "string", "description": "Optional Midjourney model ID." },
                    "output_path": { "type": "string", "description": "Optional local file path or directory for saving the output image." },
                    "wait_seconds": { "type": "integer", "minimum": 5, "maximum": 180, "description": "Optional max seconds to wait for completion." }
                },
                "required": ["task_id", "custom_id"]
            }
        }
    ])
}

fn tool_error(message: impl AsRef<str>) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": message.as_ref() }]
    })
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn arg_u8(args: &Value, key: &str) -> Option<u8> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
}

fn arg_wait_duration(args: &Value) -> Duration {
    let secs = args
        .get("wait_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_WAIT_SECS)
        .clamp(5, MAX_WAIT_SECS);
    Duration::from_secs(secs)
}

async fn dispatch_tool_call<W: Write>(
    tool_name: &str,
    args: &Value,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
) -> Value {
    let credential = match (ctx.credential_loader)() {
        Ok(cred) => cred,
        Err(message) => return tool_error(message),
    };

    match tool_name {
        "list_image_models" => {
            let summary = json!({
                "origin": credential.origin,
                "defaultModel": credential.default_model,
                "models": credential.models.iter().map(|m| json!({
                    "modelId": m.model_id,
                    "billingGroup": m.billing_group,
                    "protocol": m.protocol.as_str(),
                })).collect::<Vec<_>>()
            });
            json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&summary).unwrap_or_default()
                }]
            })
        }
        "generate_image" => handle_generate(&credential, args, progress_token, writer, ctx).await,
        "edit_image" => handle_edit(&credential, args, progress_token, writer, ctx).await,
        "get_image_task" => handle_get_task(&credential, args, progress_token, writer, ctx).await,
        "mj_action" => handle_mj_action(&credential, args, progress_token, writer, ctx).await,
        _ => tool_error(format!("Unknown tool: {tool_name}")),
    }
}

fn resolve_target_model<'a>(
    credential: &'a ImageMcpCredential,
    requested: Option<&str>,
) -> Result<&'a ImageModelCredential, String> {
    credential.resolve_model(requested).ok_or_else(|| {
        let available: Vec<&str> = credential
            .models
            .iter()
            .map(|m| m.model_id.as_str())
            .collect();
        format!(
            "Requested model is not configured in YesChoy image MCP. Available models: {}",
            available.join(", ")
        )
    })
}

fn resolve_mj_model<'a>(
    credential: &'a ImageMcpCredential,
    requested: Option<&str>,
) -> Result<&'a ImageModelCredential, String> {
    if let Some(name) = requested {
        let model = resolve_target_model(credential, Some(name))?;
        if model.protocol != ImageProtocol::MjAsync {
            return Err(format!(
                "Model '{}' uses {} rather than mj_async.",
                model.model_id,
                model.protocol.as_str()
            ));
        }
        return Ok(model);
    }
    credential
        .models
        .iter()
        .find(|m| m.protocol == ImageProtocol::MjAsync)
        .ok_or_else(|| "No Midjourney async model is configured in YesChoy image MCP.".to_owned())
}

async fn handle_generate<W: Write>(
    credential: &ImageMcpCredential,
    args: &Value,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
) -> Value {
    let Some(prompt) = arg_str(args, "prompt") else {
        return tool_error("Missing required parameter: prompt");
    };
    let model = match resolve_target_model(credential, arg_str(args, "model")) {
        Ok(model) => model,
        Err(err) => return tool_error(err),
    };
    let started = Instant::now();
    let output_path = arg_str(args, "output_path");

    match model.protocol {
        ImageProtocol::OpenaiImages => {
            let req = OpenAiGenerateRequest {
                model: &model.model_id,
                prompt,
                size: arg_str(args, "size"),
                quality: arg_str(args, "quality"),
                n: arg_u8(args, "n"),
                background: arg_str(args, "background"),
                output_format: arg_str(args, "output_format"),
            };
            match openai_images::generate(&ctx.client, &credential.origin, &model.api_key, &req)
                .await
            {
                Ok(items) => save_openai_items(&model.model_id, items, output_path, started),
                Err(err) => tool_error(err),
            }
        }
        ImageProtocol::MjAsync => {
            let task_id = match mj_async::submit_imagine(
                &ctx.client,
                &credential.origin,
                &model.api_key,
                &model.model_id,
                prompt,
                arg_str(args, "aspect_ratio"),
                &[],
            )
            .await
            {
                Ok(id) => id,
                Err(err) => return tool_error(err),
            };
            poll_and_finalize_mj(
                credential,
                model,
                &task_id,
                output_path,
                arg_wait_duration(args),
                progress_token,
                writer,
                ctx,
                started,
            )
            .await
        }
    }
}

async fn handle_edit<W: Write>(
    credential: &ImageMcpCredential,
    args: &Value,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
) -> Value {
    let Some(prompt) = arg_str(args, "prompt") else {
        return tool_error("Missing required parameter: prompt");
    };
    let Some(image_paths) = args.get("images").and_then(Value::as_array) else {
        return tool_error("Missing required parameter: images (array of local paths)");
    };
    if image_paths.is_empty() || image_paths.len() > MAX_REFERENCE_IMAGES {
        return tool_error(format!(
            "Parameter 'images' must contain between 1 and {MAX_REFERENCE_IMAGES} paths"
        ));
    }
    let mut loaded = Vec::with_capacity(image_paths.len());
    for entry in image_paths {
        let Some(path) = entry.as_str() else {
            return tool_error("Each entry in 'images' must be a string path");
        };
        match read_reference_image(path) {
            Ok(img) => loaded.push(img),
            Err(err) => return tool_error(err),
        }
    }
    let mask = match arg_str(args, "mask") {
        Some(mask_path) => match read_reference_image(mask_path) {
            Ok(img) => Some(img),
            Err(err) => return tool_error(err),
        },
        None => None,
    };
    let model = match resolve_target_model(credential, arg_str(args, "model")) {
        Ok(model) => model,
        Err(err) => return tool_error(err),
    };
    let started = Instant::now();
    let output_path = arg_str(args, "output_path");

    match model.protocol {
        ImageProtocol::OpenaiImages => {
            let req = OpenAiEditRequest {
                model: &model.model_id,
                prompt,
                images: &loaded,
                mask: mask.as_ref(),
                size: arg_str(args, "size"),
                quality: arg_str(args, "quality"),
                n: arg_u8(args, "n"),
            };
            match openai_images::edit(&ctx.client, &credential.origin, &model.api_key, &req).await {
                Ok(items) => save_openai_items(&model.model_id, items, output_path, started),
                Err(err) => tool_error(err),
            }
        }
        ImageProtocol::MjAsync => {
            let task_id = match mj_async::submit_imagine(
                &ctx.client,
                &credential.origin,
                &model.api_key,
                &model.model_id,
                prompt,
                arg_str(args, "aspect_ratio"),
                &loaded,
            )
            .await
            {
                Ok(id) => id,
                Err(err) => return tool_error(err),
            };
            poll_and_finalize_mj(
                credential,
                model,
                &task_id,
                output_path,
                arg_wait_duration(args),
                progress_token,
                writer,
                ctx,
                started,
            )
            .await
        }
    }
}

async fn handle_get_task<W: Write>(
    credential: &ImageMcpCredential,
    args: &Value,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
) -> Value {
    let Some(task_id) = arg_str(args, "task_id") else {
        return tool_error("Missing required parameter: task_id");
    };
    let model = match resolve_mj_model(credential, arg_str(args, "model")) {
        Ok(model) => model,
        Err(err) => return tool_error(err),
    };
    let started = Instant::now();
    poll_and_finalize_mj(
        credential,
        model,
        task_id,
        arg_str(args, "output_path"),
        arg_wait_duration(args),
        progress_token,
        writer,
        ctx,
        started,
    )
    .await
}

async fn handle_mj_action<W: Write>(
    credential: &ImageMcpCredential,
    args: &Value,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
) -> Value {
    let Some(task_id) = arg_str(args, "task_id") else {
        return tool_error("Missing required parameter: task_id");
    };
    let Some(custom_id) = arg_str(args, "custom_id") else {
        return tool_error("Missing required parameter: custom_id");
    };
    let model = match resolve_mj_model(credential, arg_str(args, "model")) {
        Ok(model) => model,
        Err(err) => return tool_error(err),
    };
    let started = Instant::now();
    let next_task_id = match mj_async::submit_action(
        &ctx.client,
        &credential.origin,
        &model.api_key,
        &model.model_id,
        task_id,
        custom_id,
    )
    .await
    {
        Ok(id) => id,
        Err(err) => return tool_error(err),
    };
    poll_and_finalize_mj(
        credential,
        model,
        &next_task_id,
        arg_str(args, "output_path"),
        arg_wait_duration(args),
        progress_token,
        writer,
        ctx,
        started,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn poll_and_finalize_mj<W: Write>(
    credential: &ImageMcpCredential,
    model: &ImageModelCredential,
    task_id: &str,
    output_path: Option<&str>,
    wait_timeout: Duration,
    progress_token: Option<&Value>,
    writer: &mut W,
    ctx: &ServerContext,
    started: Instant,
) -> Value {
    let mut progress_notes: Vec<(u64, String)> = Vec::new();
    let outcome = mj_async::poll_until_done(
        &ctx.client,
        &credential.origin,
        &model.api_key,
        &model.model_id,
        task_id,
        wait_timeout,
        ctx.poll_interval,
        |pct, status| {
            progress_notes.push((pct, status.to_owned()));
        },
    )
    .await;

    if let (Some(token), Some((pct, status))) = (progress_token, progress_notes.last()) {
        let note = json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": token,
                "progress": pct,
                "total": 100,
                "message": format!("Midjourney task {task_id}: {status} ({pct}%)")
            }
        });
        let _ = write_json_line(writer, &note);
    }

    match outcome {
        Ok(MjPollOutcome::Completed {
            task_id,
            image_url,
            buttons,
        }) => {
            let bytes = match download_image_bytes(&ctx.client, &image_url).await {
                Ok(bytes) => bytes,
                Err(err) => {
                    return tool_error(format!(
                        "Midjourney task {task_id} finished, but downloading image failed: {err}"
                    ));
                }
            };
            let (mime_type, ext) = sniff_image_type(&bytes).unwrap_or(("image/png", "png"));
            let target = match resolve_output_path(output_path, ext, 0, 1) {
                Ok(path) => path,
                Err(err) => return tool_error(err),
            };
            if let Err(err) = write_image_atomic(&target, &bytes) {
                return tool_error(err);
            }
            format_saved_result(
                &model.model_id,
                "mj_async",
                &[(target, bytes, mime_type, None)],
                Some(&task_id),
                &buttons,
                started,
            )
        }
        Ok(MjPollOutcome::Pending {
            task_id,
            status,
            progress,
        }) => {
            let summary = json!({
                "status": "pending",
                "taskId": task_id,
                "model": model.model_id,
                "mjStatus": status,
                "progress": progress,
                "nextAction": "Call get_image_task with this task_id to continue waiting without resubmitting."
            });
            json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&summary).unwrap_or_default()
                }]
            })
        }
        Err(err) => tool_error(err),
    }
}

fn save_openai_items(
    model_id: &str,
    items: Vec<openai_images::GeneratedImageItem>,
    output_path: Option<&str>,
    started: Instant,
) -> Value {
    let total = items.len();
    let mut saved = Vec::with_capacity(total);
    for (index, item) in items.into_iter().enumerate() {
        let target = match resolve_output_path(output_path, item.ext, index, total) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };
        if let Err(err) = write_image_atomic(&target, &item.bytes) {
            return tool_error(err);
        }
        saved.push((target, item.bytes, item.mime_type, item.revised_prompt));
    }
    format_saved_result(model_id, "openai_images", &saved, None, &[], started)
}

fn format_saved_result(
    model_id: &str,
    protocol: &str,
    saved: &[(std::path::PathBuf, Vec<u8>, &'static str, Option<String>)],
    task_id: Option<&str>,
    buttons: &[MjButton],
    started: Instant,
) -> Value {
    let files: Vec<Value> = saved
        .iter()
        .map(|(path, bytes, mime, revised)| {
            let mut entry = json!({
                "path": path.to_string_lossy(),
                "mimeType": mime,
                "bytes": bytes.len(),
            });
            if let Some(revised) = revised {
                entry["revisedPrompt"] = Value::String(revised.clone());
            }
            entry
        })
        .collect();

    let mut summary = json!({
        "status": "completed",
        "model": model_id,
        "protocol": protocol,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "files": files,
    });
    if let Some(task_id) = task_id {
        summary["taskId"] = Value::String(task_id.to_owned());
    }
    if !buttons.is_empty() {
        summary["buttons"] = serde_json::to_value(buttons).unwrap_or(Value::Null);
    }

    let mut content = vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&summary).unwrap_or_default()
    })];

    // 单张且体积适中时附带 MCP image 块，方便 Claude Desktop 等桌面客户端直接内联预览。
    if let [(.., bytes, mime, _)] = saved {
        if bytes.len() <= MAX_INLINE_IMAGE_BYTES {
            content.push(json!({
                "type": "image",
                "data": STANDARD.encode(bytes),
                "mimeType": mime,
            }));
        }
    }

    json!({ "content": content })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use axum::{
        body::Bytes,
        extract::Path as AxumPath,
        http::{header, HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;

    const SAMPLE_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE,
    ];

    fn test_temp_dir(label: &str) -> std::path::PathBuf {
        let dir = env::temp_dir().join(format!(
            "yeschoy-image-mcp-{label}-{}",
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn make_context(origin: String) -> ServerContext {
        let cred = ImageMcpCredential {
            version: ImageMcpCredential::CURRENT_VERSION,
            line_id: "station_key:https://example.com".to_owned(),
            origin,
            default_model: "gpt-image-1.5".to_owned(),
            models: vec![
                ImageModelCredential {
                    model_id: "gpt-image-1.5".to_owned(),
                    billing_group: "default".to_owned(),
                    api_key: "sk-openai-image-key-1234567890".to_owned(),
                    protocol: ImageProtocol::OpenaiImages,
                },
                ImageModelCredential {
                    model_id: "mj_imagine".to_owned(),
                    billing_group: "mj".to_owned(),
                    api_key: "sk-mj-async-key-12345678901234".to_owned(),
                    protocol: ImageProtocol::MjAsync,
                },
            ],
            pasted_key: false,
            updated_at_epoch_ms: 1,
        };
        ServerContext {
            client: Client::builder().no_proxy().build().expect("test client"),
            poll_interval: Duration::from_millis(10),
            credential_loader: Box::new(move || Ok(cred.clone())),
        }
    }

    async fn run_requests(ctx: &ServerContext, lines: &[Value]) -> Vec<Value> {
        let input = lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let reader = BufReader::new(input.as_bytes());
        let mut out = Vec::new();
        serve_stdio(reader, &mut out, ctx)
            .await
            .expect("serve_stdio");
        String::from_utf8(out)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).expect("valid JSON-RPC line"))
            .collect()
    }

    #[tokio::test]
    async fn initialize_list_and_list_models_work_over_stdio() {
        let ctx = make_context("https://yeschoy.com".to_owned());
        let replies = run_requests(
            &ctx,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_image_models","arguments":{}}}),
            ],
        )
        .await;

        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], SERVER_NAME);
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        let models_text = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(models_text.contains("gpt-image-1.5"));
        assert!(models_text.contains("mj_async"));
        // 绝对不能泄露任何 API Key。
        assert!(!models_text.contains("sk-"));
    }

    #[tokio::test]
    async fn openai_generate_and_edit_save_images_to_disk() {
        let edit_saw_multipart = Arc::new(AtomicUsize::new(0));
        let edit_flag = Arc::clone(&edit_saw_multipart);

        let app = Router::new()
            .route(
                "/v1/images/generations",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                        Some("Bearer sk-openai-image-key-1234567890")
                    );
                    assert_eq!(body["model"], "gpt-image-1.5");
                    Json(json!({
                        "data": [{
                            "b64_json": STANDARD.encode(SAMPLE_PNG),
                            "revised_prompt": "a crisp pixel cat"
                        }]
                    }))
                }),
            )
            .route(
                "/v1/images/edits",
                post(move |headers: HeaderMap, body: Bytes| {
                    let flag = Arc::clone(&edit_flag);
                    async move {
                        let ct = headers
                            .get(header::CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        assert!(ct.starts_with("multipart/form-data; boundary="));
                        assert!(body.windows(SAMPLE_PNG.len()).any(|w| w == SAMPLE_PNG));
                        flag.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "data": [{ "b64_json": STANDARD.encode(SAMPLE_PNG) }]
                        }))
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = test_temp_dir("openai");
        let gen_out = dir.join("cat.png");
        let edit_out = dir.join("cat-edited.png");
        let ctx = make_context(format!("http://{addr}"));

        let replies = run_requests(
            &ctx,
            &[
                json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{
                        "name":"generate_image",
                        "arguments":{
                            "prompt":"a pixel cat",
                            "size":"1024x1024",
                            "output_path": gen_out.to_string_lossy()
                        }
                    }
                }),
                json!({
                    "jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{
                        "name":"edit_image",
                        "arguments":{
                            "prompt":"add a wizard hat",
                            "images":[gen_out.to_string_lossy()],
                            "output_path": edit_out.to_string_lossy()
                        }
                    }
                }),
            ],
        )
        .await;

        assert!(replies[0]["result"].get("isError").is_none());
        assert_eq!(std::fs::read(&gen_out).unwrap(), SAMPLE_PNG);
        assert_eq!(replies[0]["result"]["content"][1]["type"], "image");

        assert!(replies[1]["result"].get("isError").is_none());
        assert_eq!(std::fs::read(&edit_out).unwrap(), SAMPLE_PNG);
        assert_eq!(edit_saw_multipart.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mj_async_submit_poll_download_and_action_work_end_to_end() {
        let polls = Arc::new(AtomicUsize::new(0));
        let polls_clone = Arc::clone(&polls);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let img_url = format!("{base_url}/cdn/result.png");
        let img_url_for_fetch = img_url.clone();

        let app = Router::new()
            .route(
                "/mj/submit/imagine",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                        Some("Bearer sk-mj-async-key-12345678901234")
                    );
                    assert_eq!(body["botType"], "MID_JOURNEY");
                    assert!(body["prompt"].as_str().unwrap().contains("--ar 16:9"));
                    Json(json!({ "code": 1, "description": "submitted", "result": "mjtask_001" }))
                }),
            )
            .route(
                "/mj/submit/action",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["taskId"], "mjtask_001");
                    assert_eq!(body["customId"], "MJ::JOB::upsample::1::abc");
                    Json(json!({ "code": 1, "description": "submitted", "result": "mjtask_002" }))
                }),
            )
            .route(
                "/mj/task/{id}/fetch",
                get(move |AxumPath(id): AxumPath<String>| {
                    let count = polls_clone.fetch_add(1, Ordering::SeqCst);
                    let url = img_url_for_fetch.clone();
                    async move {
                        if id == "mjtask_001" && count == 0 {
                            return Json(json!({
                                "id": id,
                                "status": "IN_PROGRESS",
                                "progress": "45%"
                            }));
                        }
                        Json(json!({
                            "id": id,
                            "status": "SUCCESS",
                            "progress": "100%",
                            "imageUrl": url,
                            "buttons": [{
                                "customId": "MJ::JOB::upsample::1::abc",
                                "label": "U1",
                                "emoji": ""
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/cdn/result.png",
                get(|| async {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "image/png")],
                        SAMPLE_PNG,
                    )
                }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = test_temp_dir("mj");
        let grid_out = dir.join("grid.png");
        let up_out = dir.join("upscaled.png");
        let ctx = make_context(base_url);

        let replies = run_requests(
            &ctx,
            &[
                json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{
                        "name":"generate_image",
                        "arguments":{
                            "model":"mj_imagine",
                            "prompt":"cyberpunk greenhouse",
                            "aspect_ratio":"16:9",
                            "output_path": grid_out.to_string_lossy()
                        }
                    }
                }),
                json!({
                    "jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{
                        "name":"mj_action",
                        "arguments":{
                            "task_id":"mjtask_001",
                            "custom_id":"MJ::JOB::upsample::1::abc",
                            "output_path": up_out.to_string_lossy()
                        }
                    }
                }),
            ],
        )
        .await;

        assert!(replies[0]["result"].get("isError").is_none());
        let text0 = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text0.contains("MJ::JOB::upsample::1::abc"));
        assert_eq!(std::fs::read(&grid_out).unwrap(), SAMPLE_PNG);

        assert!(replies[1]["result"].get("isError").is_none());
        assert_eq!(std::fs::read(&up_out).unwrap(), SAMPLE_PNG);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_validation_rejects_parent_traversal() {
        assert!(resolve_output_path(Some("/tmp/../etc/evil.png"), "png", 0, 1).is_err());
        assert!(read_reference_image("/tmp/../etc/passwd").is_err());
    }
}
