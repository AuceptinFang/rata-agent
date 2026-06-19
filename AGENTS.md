# rata-agent

Rata-agent is an rust-and-lua-based easy demo agent client which is designed to equip with the popular features including two parts :

- basic features : persona, memory based with files but RAG, tool-call (including subagent), MCP , skills and specially designed harness.
- exploring features : Proactive agent, emotion system and a day/night rhythm driving long-term memory consolidation.

What's more, rata-agent is expected to provide a beautiful and modern ui with rata-tui.

This project is not expected to implement :

- social media connection
- gui
- RAG
- sandbox

## ToolChain

- Rust tokio rata-tui and other dependency
- lua
- SQLite if needed

## Discipline

- input should be an interface so that can be mocked in test
- When handle complicated model, search others first instead of rewriting thousands of codes.
- implement easy to use tool like macro for hot function
- write test when you finish a module.
- long-term memory is written only by the subconscious agent in night mode through a controlled tool loop, never freely by the model.

## Structure

### General

There are three directories in the root.

- skills functions as following
- scripts stores lua scripts for tools definition.
- src for rust code
- maybe more

config file should be lua file.

registry.lua functions as following.
config.lua defines the basic system config.
emotion.json stores the current emotion state, including the `time` (day/night) rhythm.
persona.md stores the main agent persona.

### persona

An hot-reloadable text file loaded to the process which is hot-reloadable.

### memory

Short-term memory is session-based.

There shall be more than one sessions in the system. At the beginning, there are user-input session and self heartbeat session.

Long-term memory is file-based, not RAG. It is the product of the subconscious agent's intense work during the night phase. During day, the subconscious caches every session's historical events into a private buffer. During night, it consolidates that buffer into long-term memory files through a tool loop (shell only), then clears the buffer on waking. Short-term memory is never cleared by the rhythm.

See skills/subconscious_night/SKILL.md for the four-step workflow and skills/subconscious_day/SKILL.md for the day rules.

### day / night rhythm

`time` (day / night) lives in emotion.json alongside energy/boredom/curiosity/mood, and only the subconscious can change it.

- sleep (day -> night) : requested by the subconscious, allowed only when energy < 5, otherwise it is told it still has energy.
- wake (night -> day) : called by the subconscious after memory consolidation finishes.
- During night, the global event queue keeps accepting events but the subconscious does not process new ones (deferred to the next day). The main agent only receives messages and does not run the LLM.
- On wake, the subconscious clears its event buffer and trims old events up to a waterline recorded at night start; events queued during night are kept for the next day.

### tool-call

The core feature for tool-call is hot-reloadable with lua.

There will be a registry.lua which is re-loaded when modified. So changes in this file is isolated from the agent process, just like getting a config from a well-known url.

Each entry in registry.lua shall be a fixed structure :

- prompt (description)
- name
- a function to start the tool like :

```lua
return {
    {
        name = "run_shell_command",
        description = "A tool to run local shell commands.",
        -- 增加 parameters 字段，严格对齐 LLM 的 Tool Schema
        parameters = {
            type = "object",
            properties = {
                command = { type = "string", description = "The shell command to execute" }
            },
            required = { "command" }
        },
        -- input 会是一个解析后的 Lua Table (Dict)
        execute = function(input)
            local cmd = input.command
            local handle = io.popen(cmd)
            local result = handle:read("*a")
            handle:close()
            return result
        end
    }
}
```

Thus there should be an entry to collect all the tools' prompts and run desired function with name.

The night memory loop reuses the same registry but only exposes `run_shell_command` to the LLM.

### MCP

This has standard implementation and should use others lib.

### skill

There are some skills copied from the open-source project hermes in ./skills/ and these should be loaded when needed.

For the main agent, skills are mounted as an index only; the model `cat`s the SKILL.md on demand.

The subconscious skills (skills/subconscious_day/SKILL.md, skills/subconscious_night/SKILL.md) are exceptions : the subconscious loads their full text in day/night mode as the system prompt, not the index.

### Proactive and emotion and harness

There shall be two long-term agents in the system : subconscious agent and main agent.

There shall be more than one sessions in the system. At the beginning, there are user-input session and self heartbeat session.

An `Event Queue` records every input / tool-call result / heartbeat / emotion state / other information, which is cross-session. The subconscious agent will read the queue and inject prompts to the main agent and modify the emotion.

Then comes the emotion which can be sensed by both but only modified by the subconscious agent. Emotion includes the `time` field controlling the day/night behavior split.

Harness will be surrounding the system to ensure the information transport.

## Config

I do not want to restart and re-compile the whole project because of the changes of config files or system prompts, so the basic prompts for both agents should be defined outside and reload to the process when modified too.

base_url and api-key are parts of the config.

Note : `time` is not in config.lua. It is runtime state in emotion.json, switched by the subconscious.

## Current

A running ratatui client wired into the main agent loop with multi-round tool calls, an MCP client, a subconscious tool-loop agent (day/night rhythm) writing emotion.json and consolidating long-term memory in night mode, and an OpenAI-compatible SSE network server.

The day/night rhythm and night long-term memory consolidation are implemented. See README "long-term memory and day/night rhythm" section. Main-agent long-term-memory readback and file hot-reload are not yet implemented.
