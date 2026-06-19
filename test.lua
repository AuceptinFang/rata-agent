--[[
-- test.lua

-- 1. 模拟输入数据
local raw_json = '{"query": "rust ai framework", "limit": 2}'
local tool_name = "search"

-- 2. 设置绝对路径
local project_dir = "/home/auceptin/Programs/rust/rata-agent"
local uv_path = "/home/auceptin/.local/bin/uv"
local api_key = "tvly-YOUR_TAVILY_KEY"

-- 3. 组装命令（注意末尾是 2>/dev/null，直接把 Python 日志扔进黑洞）
local cmd = string.format(
	"cd %s && echo '%s' | env TAVILY_API_KEY=%s %s run python tools/web_tools.py %s 2>/dev/null",
	project_dir,
	raw_json,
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

-- 5. 打印最终结果（除了 JSON 什么都不输出）
if result == nil or result:match("^%s*$") then
	print('{"error": "Empty output"}')
else
	-- io.write 不会自动加换行符，原汁原味输出
	io.write(result)
end
]]
