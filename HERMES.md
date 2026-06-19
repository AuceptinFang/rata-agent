# Hermes 配置

启动 TUI，同时监听 Hermes：

```bash
cargo run
```

只监听 Hermes，不启动 TUI：

```bash
cargo run -- --network
```

`config.lua`：

```lua
network = {
  host = "127.0.0.1",
  port = 8642,
}
```

Hermes 配置：

```yaml
gateway:
  proxy_url: http://127.0.0.1:8642
```

只填 base URL，不要加 `/v1/chat/completions`。

接口：

```text
POST /v1/chat/completions
Content-Type: application/json
X-Hermes-Session-Id: <session-id>
```

响应 SSE：

```text
data: {"choices":[{"delta":{"content":"回答内容"}}]}

data: [DONE]
```

测试：

```bash
curl -N http://127.0.0.1:8642/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -H 'X-Hermes-Session-Id: demo-session' \
  -d '{"model":"hermes-agent","stream":true,"messages":[{"role":"user","content":"你好"}]}'
```
