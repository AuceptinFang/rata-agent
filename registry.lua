local function json_get_string(json, key)
	-- 从 JSON 字符串中提取指定 key 的字符串值，处理转义
	local _, value_start = json:find('"' .. key .. '"%s*:%s*"')
	if not value_start then
		return nil
	end
	local chars = {}
	local pos = value_start + 1
	while pos <= #json do
		local c = json:sub(pos, pos)
		if c == "\\" then
			local next_c = json:sub(pos + 1, pos + 1)
			chars[#chars + 1] = next_c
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

local function run_python_tool(tool_name, input)
	local escaped = input:gsub("'", "'\\''")
	-- 2. 设置绝对路径
	local project_dir = "/home/auceptin/Programs/rust/rata-agent"
	local uv_path = "/home/auceptin/.local/bin/uv"
	local api_key = "tvly-YOUR_TAVILY_KEY"

	-- 3. 组装命令（注意末尾是 2>/dev/null，直接把 Python 日志扔进黑洞）
	local cmd = string.format(
		"cd %s && echo '%s' | env TAVILY_API_KEY=%s %s run python tools/web_tools.py %s 2>/dev/null",
		project_dir,
		escaped,
		api_key,
		uv_path,
		tool_name
	)

	-- 4. 执行命令
	local handle = io.popen(cmd)
	if not handle then
		print('{"error": "io.popen failed"}')
		os.exit(1)
	end

	local result = handle:read("*a")
	handle:close()
	--print(result)
	return result
end

return {
	{
		name = "run_shell_command",
		description = "Run a local shell command and return stdout. No safety checks are applied.",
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
			-- input 是 JSON 字符串，需要解析 command 字段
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
	{
		name = "web_search",
		description = "Search the web for information. Returns up to 5 results with titles, URLs, and descriptions. Use this before web_extract to find relevant pages.",
		parameters = {
			type = "object",
			properties = {
				query = {
					type = "string",
					description = "The search query to look up on the web",
				},
				limit = {
					type = "integer",
					description = "Max results (default 5, max 20)",
				},
			},
			required = { "query" },
		},
		execute = function(input)
			return run_python_tool("search", input)
		end,
	},

	{
		name = "web_extract",
		description = "Extract content from web page URLs. Returns page content in markdown format. Pages under 5000 chars return full markdown; larger pages are LLM-summarised. Set LLM_API_KEY to enable summarisation.",
		parameters = {
			type = "object",
			properties = {
				urls = {
					type = "array",
					items = { type = "string" },
					description = "List of URLs to extract content from (max 5)",
				},
				use_llm = {
					type = "boolean",
					description = "Enable LLM summarisation for large pages (default true)",
				},
			},
			required = { "urls" },
		},
		execute = function(input)
			return run_python_tool("extract", input)
		end,
	},
	{
		name = "web_crawl",
		description = "Crawl a website to extract content from multiple pages. Good for documentation sites, knowledge bases, or exploring a domain's structure.",
		parameters = {
			type = "object",
			properties = {
				url = {
					type = "string",
					description = "The base URL to crawl (domain or full URL)",
				},
				instructions = {
					type = "string",
					description = "Optional instructions for what to find during the crawl",
				},
				depth = {
					type = "string",
					description = "Crawl depth: 'basic' (default) or 'advanced'",
				},
				use_llm = {
					type = "boolean",
					description = "Enable LLM summarisation (default true)",
				},
			},
			required = { "url" },
		},
		execute = function(input)
			return run_python_tool("crawl", input)
		end,
	},
}
