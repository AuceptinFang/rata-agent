# 必须实现

POST /v1/chat/completions

Hermes 会请求：

{
"model": "hermes-agent",
"messages": [
  {"role": "system", "content": "..."},
  {"role": "user", "content": "历史消息"},
  {"role": "assistant", "content": "历史回复"},
  {"role": "user", "content": "当前消息"}
],
"stream": true
}

请求头：

Content-Type: application/json
X-Hermes-Session-Id: <session-id>

另一端需要做的事：

1. 读取 X-Hermes-Session-Id，用它作为会话 ID。
2. 读取 messages，把最后一条 user 消息交给你的 agent。
3. 返回 SSE 流，格式必须像 OpenAI：

data: {"choices":[{"delta":{"content":"第一段"}}]}

data: {"choices":[{"delta":{"content":"第二段"}}]}

data: [DONE]

Hermes 只会解析：

choices[0].delta.content

所以另一端不需要返回 tool_calls、usage、复杂 metadata。最终文本分片放进 delta.content 即可。

最小 FastAPI 适配示例

from fastapi import FastAPI, Request, HTTPException
from fastapi.responses import StreamingResponse
import json

app = FastAPI()

@app.post("/v1/chat/completions")
async def chat_completions(request: Request):
  body = await request.json()
  session_id = request.headers.get("x-hermes-session-id", "")
  messages = body.get("messages", [])

  async def event_stream():
      # TODO: 换成你的另一个项目 agent 调用
      async for chunk in run_external_agent(session_id=session_id, messages=messages):
          payload = {
              "choices": [
                  {"delta": {"content": chunk}}
              ]
          }
          yield f"data: {json.dumps(payload, ensure_ascii=False)}\n\n"

      yield "data: [DONE]\n\n"

  return StreamingResponse(event_stream(), media_type="text/event-stream")

async def run_external_agent(session_id: str, messages: list):

# 示例：真实实现里调用你的 agent

  yield f"收到会话 {session_id}："
  yield messages[-1]["content"] if messages else ""

Hermes 这边配置

gateway:
proxy_url: <http://127.0.0.1:8642>

注意 proxy_url 填 base URL，Hermes 会自动拼 /v1/chat/completions。例如填 <http://127.0.0.1:8642，不要填到> /v1/chat/completions。
