-- inner.lua：潜意识 Agent 的工具注册表（与主 Agent 的 registry.lua 对称）。
--
-- 这里只定义 Lua 可完成的工具（shell 类）。操作 Rust 共享状态的工具
--（inject_prompt / set_emotion / set_time）由 Rust 侧以原生工具形式
-- 注册（见 proactive::build_subconscious_tools），不在此处。
--
-- 工具入参约定与 registry.lua 一致：execute 收到的是 JSON 字符串，
-- 用 string.match / json_get_string 等手动解析（见 ToolRegistry::execute）。

local function json_get_string(json, key)
	local _, value_start = json:find('"' .. key .. '"%s*:%s*"')
	if not value_start then
		return nil
	end
	local chars = {}
	local pos = value_start + 1
	while pos <= #json do
		local c = json:sub(pos, pos)
		if c == "\\" then
			chars[#chars + 1] = json:sub(pos + 1, pos + 1)
			pos = pos + 2
		elseif c == '"' then
			break
		else
			chars[#chars + 1] = c
			pos = pos + 1
		end
	end
	return table.concat(chars)
end

return {
	{
		name = "run_shell_command",
		description = "Run a local shell command and return stdout. Used by the subconscious during night memory consolidation to scan, read, write, and organize long-term memory files under the memory/ directory. No safety checks are applied.",
		parameters = {
			type = "object",
			properties = {
				command = {
					type = "string",
					description = "The shell command to execute",
				},
			},
			required = { "command" },
		},
		execute = function(input)
			local command = json_get_string(input, "command")
			if not command then
				return "failed to parse command from JSON: " .. tostring(input)
			end
			local handle, err = io.popen(command)
			if handle == nil then
				return "failed to run command: " .. tostring(err)
			end
			local result = handle:read("*a")
			handle:close()
			return result
		end,
	},
}
