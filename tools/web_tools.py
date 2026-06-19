#!/usr/bin/env python3
"""
Standalone Web Tools — web search, extract, and crawl.

No framework dependencies.  Backends: Firecrawl, Tavily, Parallel, Exa.
LLM summarization: any OpenAI-compatible API.

Usage (CLI via stdin JSON):
    echo '{"query":"Python tutorials","limit":5}' | python web_tools.py search
    echo '{"urls":["https://example.com"],"use_llm":true}' | python web_tools.py extract
    echo '{"url":"https://example.com","depth":"basic"}' | python web_tools.py crawl

Environment variables:
    WEB_BACKEND          — force backend: firecrawl | tavily | parallel | exa
    FIRECRAWL_API_KEY    — Firecrawl API key
    FIRECRAWL_API_URL    — optional self-hosted Firecrawl URL
    TAVILY_API_KEY       — Tavily API key
    PARALLEL_API_KEY     — Parallel API key
    EXA_API_KEY          — Exa API key

    # LLM summarization (optional — falls back to truncated raw content):
    LLM_BASE_URL         — OpenAI-compatible API base (default https://api.openai.com/v1)
    LLM_API_KEY          — API key (falls back to OPENAI_API_KEY)
    LLM_MODEL            — model name (default gpt-4o-mini)

    # SSRF protection toggle:
    ALLOW_PRIVATE_URLS   — set to "true" to skip private-IP blocking
"""

import asyncio
import ipaddress
import json
import logging
import os
import re
import socket
import sys
from typing import Any, Dict, List, Optional
from urllib.parse import urlparse

import httpx

# ─── Logging ──────────────────────────────────────────────────────────────────

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [%(levelname)s] %(message)s",
    datefmt="%H:%M:%S",
)
logger = logging.getLogger("web_tools")


# ═══════════════════════════════════════════════════════════════════════════════
# 1. SSRF Protection  (adapted from Hermes url_safety.py — pure stdlib)
# ═══════════════════════════════════════════════════════════════════════════════

_BLOCKED_HOSTNAMES = frozenset({
    "metadata.google.internal",
    "metadata.goog",
})

_ALWAYS_BLOCKED_IPS = frozenset({
    ipaddress.ip_address("169.254.169.254"),
    ipaddress.ip_address("169.254.170.2"),
    ipaddress.ip_address("169.254.169.253"),
    ipaddress.ip_address("fd00:ec2::254"),
    ipaddress.ip_address("100.100.100.200"),
})
_ALWAYS_BLOCKED_NETWORKS = (
    ipaddress.ip_network("169.254.0.0/16"),
)
_CGNAT_NETWORK = ipaddress.ip_network("100.64.0.0/10")

_allow_private_cache: Optional[bool] = None


def _allow_private_urls() -> bool:
    """Check whether private-IP blocking is disabled."""
    global _allow_private_cache
    if _allow_private_cache is not None:
        return _allow_private_cache
    env_val = os.getenv("ALLOW_PRIVATE_URLS", "").strip().lower()
    _allow_private_cache = env_val in ("true", "1", "yes")
    return _allow_private_cache


def _is_blocked_ip(ip: ipaddress.IPv4Address | ipaddress.IPv6Address) -> bool:
    if ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_reserved:
        return True
    if ip.is_multicast or ip.is_unspecified:
        return True
    if ip in _CGNAT_NETWORK:
        return True
    return False


def is_safe_url(url: str) -> bool:
    """Return True if the URL does NOT target a private/internal address."""
    try:
        parsed = urlparse(url)
        hostname = (parsed.hostname or "").strip().lower().rstrip(".")
        if not hostname:
            return False
        if hostname in _BLOCKED_HOSTNAMES:
            return False

        allow_all = _allow_private_urls()

        try:
            addr_info = socket.getaddrinfo(hostname, None, socket.AF_UNSPEC, socket.SOCK_STREAM)
        except socket.gaierror:
            return False

        for _family, _type, _proto, _cn, sockaddr in addr_info:
            ip_str = sockaddr[0]
            try:
                ip = ipaddress.ip_address(ip_str)
            except ValueError:
                continue

            if ip in _ALWAYS_BLOCKED_IPS or any(ip in net for net in _ALWAYS_BLOCKED_NETWORKS):
                return False

            if not allow_all and _is_blocked_ip(ip):
                return False

        return True
    except Exception:
        return False


# ═══════════════════════════════════════════════════════════════════════════════
# 2. Backend selection
# ═══════════════════════════════════════════════════════════════════════════════

def _get_backend() -> str:
    configured = os.getenv("WEB_BACKEND", "").lower().strip()
    if configured in ("exa", "parallel", "tavily", "firecrawl"):
        return configured
    for backend, env_var in [
        ("firecrawl", "FIRECRAWL_API_KEY"),
        ("tavily", "TAVILY_API_KEY"),
        ("parallel", "PARALLEL_API_KEY"),
        ("exa", "EXA_API_KEY"),
    ]:
        if os.getenv(env_var, "").strip():
            return backend
    return "firecrawl"


def _is_backend_available(backend: str) -> bool:
    if backend == "exa":
        return bool(os.getenv("EXA_API_KEY", "").strip())
    if backend == "parallel":
        return bool(os.getenv("PARALLEL_API_KEY", "").strip())
    if backend == "firecrawl":
        return bool(os.getenv("FIRECRAWL_API_KEY", "").strip() or os.getenv("FIRECRAWL_API_URL", "").strip())
    if backend == "tavily":
        return bool(os.getenv("TAVILY_API_KEY", "").strip())
    return False


# ═══════════════════════════════════════════════════════════════════════════════
# 3. LLM summarisation  (OpenAI-compatible, zero Hermes dependency)
# ═══════════════════════════════════════════════════════════════════════════════

SYSTEM_PROMPT = """You are an expert content analyst. Your job is to process web content and create a comprehensive yet concise summary that preserves all important information while dramatically reducing bulk.

Create a well-structured markdown summary that includes:
1. Key excerpts (quotes, code snippets, important facts) in their original format
2. Comprehensive summary of all other important information
3. Proper markdown formatting with headers, bullets, and emphasis

Your goal is to preserve ALL important information while reducing length. Never lose key facts, figures, insights, or actionable information. Make it scannable and well-organized."""

CHUNK_SYSTEM_PROMPT = """You are an expert content analyst processing a SECTION of a larger document. Your job is to extract and summarize the key information from THIS SECTION ONLY.

Important guidelines for chunk processing:
1. Do NOT write introductions or conclusions - this is a partial document
2. Focus on extracting ALL key facts, figures, data points, and insights from this section
3. Preserve important quotes, code snippets, and specific details verbatim
4. Use bullet points and structured formatting for easy synthesis later
5. Note any references to other sections without trying to resolve them

Your output will be combined with summaries of other sections, so focus on thorough extraction rather than narrative flow."""

SYNTHESIS_SYSTEM_PROMPT = "You synthesize multiple summaries into one cohesive, comprehensive summary. Be thorough but concise."

DEFAULT_MIN_LENGTH = 5000


def _llm_config() -> tuple[str, str, str]:
    """Return (base_url, api_key, model) for LLM summarisation."""
    base_url = os.getenv("LLM_BASE_URL", "https://api.openai.com/v1")
    api_key = os.getenv("LLM_API_KEY", os.getenv("OPENAI_API_KEY", ""))
    model = os.getenv("LLM_MODEL", "gpt-4o-mini")
    return base_url, api_key, model


def _llm_available() -> bool:
    _, api_key, _ = _llm_config()
    return bool(api_key)


async def _call_llm(
    system_prompt: str,
    user_prompt: str,
    *,
    max_tokens: int = 2000,
    temperature: float = 0.1,
    timeout: float = 120.0,
) -> Optional[str]:
    """Single LLM call via OpenAI-compatible API.  Returns None on failure."""
    base_url, api_key, model = _llm_config()
    if not api_key:
        return None

    url = f"{base_url.rstrip('/')}/chat/completions"
    payload = {
        "model": model,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_prompt},
        ],
        "temperature": temperature,
        "max_tokens": max_tokens,
    }

    for attempt in range(3):
        try:
            async with httpx.AsyncClient(timeout=httpx.Timeout(timeout)) as client:
                resp = await client.post(
                    url,
                    headers={"Authorization": f"Bearer {api_key}"},
                    json=payload,
                )
                resp.raise_for_status()
                data = resp.json()
                content = data.get("choices", [{}])[0].get("message", {}).get("content", "")
                return content or None
        except Exception as e:
            logger.warning("LLM call failed (attempt %d/3): %s", attempt + 1, str(e)[:120])
            if attempt < 2:
                await asyncio.sleep(2 ** attempt)
    return None


async def _summarise_content(
    content: str,
    url: str = "",
    title: str = "",
    min_length: int = DEFAULT_MIN_LENGTH,
) -> Optional[str]:
    """
    Summarise web content with LLM.  For very large content (>500k chars),
    splits into chunks, summarises each in parallel, then synthesises.

    Returns None if content is too short or LLM is unavailable.
    """
    MAX_CONTENT = 2_000_000
    CHUNK_THRESHOLD = 500_000
    CHUNK_SIZE = 100_000
    MAX_OUTPUT = 5000

    content_len = len(content)

    if content_len > MAX_CONTENT:
        size_mb = content_len / 1_000_000
        logger.warning("Content too large (%.1fMB), refusing", size_mb)
        return f"[Content too large to process: {size_mb:.1f}MB]"

    if content_len < min_length:
        return None

    # Build context string
    context_parts = []
    if title:
        context_parts.append(f"Title: {title}")
    if url:
        context_parts.append(f"Source: {url}")
    context_str = "\n".join(context_parts) + "\n\n" if context_parts else ""

    # ── Normal path: single-pass ──
    if content_len <= CHUNK_THRESHOLD:
        logger.info("Summarising %d chars in single pass", content_len)
        user_prompt = f"Please process this web content and create a comprehensive markdown summary:\n\n{context_str}CONTENT TO PROCESS:\n{content}\n\nCreate a markdown summary that captures all key information in a well-organized, scannable format."
        result = await _call_llm(SYSTEM_PROMPT, user_prompt, max_tokens=2000)
        if result:
            if len(result) > MAX_OUTPUT:
                result = result[:MAX_OUTPUT] + "\n\n[... truncated ...]"
            return result
        # LLM failed — fall back to truncation
        truncated = content[:MAX_OUTPUT]
        if len(content) > MAX_OUTPUT:
            truncated += f"\n\n[Showing first {MAX_OUTPUT:,} of {content_len:,} chars]"
        return truncated

    # ── Large content: chunked processing ──
    logger.info("Content large (%d chars), chunking into ~%d char pieces", content_len, CHUNK_SIZE)

    chunks = [content[i:i + CHUNK_SIZE] for i in range(0, content_len, CHUNK_SIZE)]
    logger.info("Split into %d chunks", len(chunks))

    async def _summarise_chunk(idx: int, chunk: str) -> tuple[int, Optional[str]]:
        try:
            chunk_info = f"[Chunk {idx + 1} of {len(chunks)}]"
            user_prompt = f"Extract key information from this SECTION of a larger document:\n\n{context_str}{chunk_info}\n\nSECTION CONTENT:\n{chunk}\n\nExtract all important information from this section in a structured format."
            result = await _call_llm(CHUNK_SYSTEM_PROMPT, user_prompt, max_tokens=3000)
            if result:
                logger.info("Chunk %d/%d: %d → %d chars", idx + 1, len(chunks), len(chunk), len(result))
            return idx, result
        except Exception as e:
            logger.warning("Chunk %d/%d failed: %s", idx + 1, len(chunks), str(e)[:80])
            return idx, None

    tasks = [_summarise_chunk(i, c) for i, c in enumerate(chunks)]
    results = await asyncio.gather(*tasks)

    summaries = []
    for idx, summary in sorted(results, key=lambda x: x[0]):
        if summary:
            summaries.append(f"## Section {idx + 1}\n{summary}")

    if not summaries:
        logger.warning("All chunk summarisations failed")
        truncated = content[:MAX_OUTPUT]
        return truncated + f"\n\n[Truncated — showing first {MAX_OUTPUT:,} of {content_len:,} chars]"

    logger.info("Got %d/%d chunk summaries", len(summaries), len(chunks))

    if len(summaries) == 1:
        result = summaries[0]
        return result[:MAX_OUTPUT] + ("\n\n[... truncated ...]" if len(result) > MAX_OUTPUT else "")

    # Synthesis pass
    combined = "\n\n---\n\n".join(summaries)
    synthesis_prompt = f"""You have been given summaries of different sections of a large document. Synthesize these into ONE cohesive, comprehensive summary that:
1. Removes redundancy between sections
2. Preserves all key facts, figures, and actionable information
3. Is well-organized with clear structure
4. Is under {MAX_OUTPUT} characters

{context_str}SECTION SUMMARIES:
{combined}

Create a single, unified markdown summary."""

    result = await _call_llm(SYNTHESIS_SYSTEM_PROMPT, synthesis_prompt, max_tokens=4000)
    if result:
        if len(result) > MAX_OUTPUT:
            result = result[:MAX_OUTPUT] + "\n\n[... truncated ...]"
        return result

    # Fallback: concatenate
    fallback = "\n\n".join(summaries)
    if len(fallback) > MAX_OUTPUT:
        fallback = fallback[:MAX_OUTPUT] + "\n\n[... truncated ...]"
    return fallback


# ═══════════════════════════════════════════════════════════════════════════════
# 4. Tavily backend  (pure HTTP, no SDK needed)
# ═══════════════════════════════════════════════════════════════════════════════

TAVILY_BASE = os.getenv("TAVILY_BASE_URL", "https://api.tavily.com")


def _tavily_request(endpoint: str, payload: dict) -> dict:
    api_key = os.getenv("TAVILY_API_KEY")
    if not api_key:
        raise ValueError("TAVILY_API_KEY not set. Get one at https://app.tavily.com/home")
    payload["api_key"] = api_key
    url = f"{TAVILY_BASE.rstrip('/')}/{endpoint.lstrip('/')}"
    logger.info("Tavily %s: %s", endpoint, url)
    resp = httpx.post(url, json=payload, timeout=60)
    resp.raise_for_status()
    return resp.json()


def _normalize_tavily_search(response: dict) -> dict:
    web_results = []
    for i, r in enumerate(response.get("results", [])):
        web_results.append({
            "title": r.get("title", ""),
            "url": r.get("url", ""),
            "description": r.get("content", ""),
            "position": i + 1,
        })
    return {"success": True, "data": {"web": web_results}}


def _normalize_tavily_documents(response: dict, fallback_url: str = "") -> List[Dict[str, Any]]:
    docs: List[Dict[str, Any]] = []
    for r in response.get("results", []):
        url = r.get("url", fallback_url)
        raw = r.get("raw_content", "") or r.get("content", "")
        docs.append({
            "url": url,
            "title": r.get("title", ""),
            "content": raw,
            "raw_content": raw,
            "metadata": {"sourceURL": url, "title": r.get("title", "")},
        })
    for fail in response.get("failed_results", []):
        docs.append({
            "url": fail.get("url", fallback_url),
            "title": "",
            "content": "",
            "error": fail.get("error", "extraction failed"),
            "metadata": {"sourceURL": fail.get("url", fallback_url)},
        })
    for fail_url in response.get("failed_urls", []):
        url_str = str(fail_url)
        docs.append({
            "url": url_str,
            "title": "",
            "content": "",
            "error": "extraction failed",
            "metadata": {"sourceURL": url_str},
        })
    return docs


# ═══════════════════════════════════════════════════════════════════════════════
# 5. Exa backend
# ═══════════════════════════════════════════════════════════════════════════════

_exa_client = None


def _get_exa_client():
    global _exa_client
    if _exa_client is None:
        api_key = os.getenv("EXA_API_KEY")
        if not api_key:
            raise ValueError("EXA_API_KEY not set. Get one at https://exa.ai")
        from exa_py import Exa
        _exa_client = Exa(api_key=api_key)
    return _exa_client


def _exa_search(query: str, limit: int = 10) -> dict:
    logger.info("Exa search: '%s' (limit=%d)", query, limit)
    response = _get_exa_client().search(
        query,
        num_results=limit,
        contents={"highlights": True},
    )
    web_results = []
    for i, r in enumerate(response.results or []):
        highlights = r.highlights or []
        web_results.append({
            "url": r.url or "",
            "title": r.title or "",
            "description": " ".join(highlights) if highlights else "",
            "position": i + 1,
        })
    return {"success": True, "data": {"web": web_results}}


def _exa_extract(urls: List[str]) -> List[Dict[str, Any]]:
    logger.info("Exa extract: %d URL(s)", len(urls))
    response = _get_exa_client().get_contents(urls, text=True)
    results = []
    for r in response.results or []:
        content = r.text or ""
        url = r.url or ""
        title = r.title or ""
        results.append({
            "url": url, "title": title,
            "content": content, "raw_content": content,
            "metadata": {"sourceURL": url, "title": title},
        })
    return results


# ═══════════════════════════════════════════════════════════════════════════════
# 6. Parallel backend
# ═══════════════════════════════════════════════════════════════════════════════

_parallel_client = None
_async_parallel_client = None


def _get_parallel_client():
    global _parallel_client
    if _parallel_client is None:
        api_key = os.getenv("PARALLEL_API_KEY")
        if not api_key:
            raise ValueError("PARALLEL_API_KEY not set. Get one at https://parallel.ai")
        from parallel import Parallel
        _parallel_client = Parallel(api_key=api_key)
    return _parallel_client


def _get_async_parallel_client():
    global _async_parallel_client
    if _async_parallel_client is None:
        api_key = os.getenv("PARALLEL_API_KEY")
        if not api_key:
            raise ValueError("PARALLEL_API_KEY not set. Get one at https://parallel.ai")
        from parallel import AsyncParallel
        _async_parallel_client = AsyncParallel(api_key=api_key)
    return _async_parallel_client


def _parallel_search(query: str, limit: int = 5) -> dict:
    mode = os.getenv("PARALLEL_SEARCH_MODE", "agentic").lower()
    if mode not in ("fast", "one-shot", "agentic"):
        mode = "agentic"
    logger.info("Parallel search: '%s' (mode=%s, limit=%d)", query, mode, limit)
    response = _get_parallel_client().beta.search(
        search_queries=[query],
        objective=query,
        mode=mode,
        max_results=min(limit, 20),
    )
    web_results = []
    for i, r in enumerate(response.results or []):
        excerpts = r.excerpts or []
        web_results.append({
            "url": r.url or "",
            "title": r.title or "",
            "description": " ".join(excerpts) if excerpts else "",
            "position": i + 1,
        })
    return {"success": True, "data": {"web": web_results}}


async def _parallel_extract(urls: List[str]) -> List[Dict[str, Any]]:
    logger.info("Parallel extract: %d URL(s)", len(urls))
    response = await _get_async_parallel_client().beta.extract(urls=urls, full_content=True)
    results = []
    for r in response.results or []:
        content = r.full_content or ""
        if not content:
            content = "\n\n".join(r.excerpts or [])
        url = r.url or ""
        title = r.title or ""
        results.append({
            "url": url, "title": title,
            "content": content, "raw_content": content,
            "metadata": {"sourceURL": url, "title": title},
        })
    for err in response.errors or []:
        results.append({
            "url": err.url or "", "title": "",
            "content": "", "error": err.content or err.error_type or "extraction failed",
            "metadata": {"sourceURL": err.url or ""},
        })
    return results


# ═══════════════════════════════════════════════════════════════════════════════
# 7. Firecrawl backend  (simplified — no Nous gateway)
# ═══════════════════════════════════════════════════════════════════════════════

_firecrawl_client = None
_firecrawl_cfg = None


def _get_firecrawl_client():
    global _firecrawl_client, _firecrawl_cfg
    from firecrawl import Firecrawl

    api_key = os.getenv("FIRECRAWL_API_KEY", "").strip()
    api_url = os.getenv("FIRECRAWL_API_URL", "").strip()
    cfg = (api_key, api_url)

    if _firecrawl_client is not None and _firecrawl_cfg == cfg:
        return _firecrawl_client

    kwargs = {}
    if api_key:
        kwargs["api_key"] = api_key
    if api_url:
        kwargs["api_url"] = api_url

    _firecrawl_client = Firecrawl(**kwargs)
    _firecrawl_cfg = cfg
    return _firecrawl_client


# ── Data normalisation helpers ────────────────────────────────────────────────

def _to_plain(value: Any) -> Any:
    if value is None:
        return None
    if isinstance(value, (dict, list, str, int, float, bool)):
        return value
    if hasattr(value, "model_dump"):
        try:
            return value.model_dump()
        except Exception:
            pass
    if hasattr(value, "__dict__"):
        try:
            return {k: v for k, v in value.__dict__.items() if not k.startswith("_")}
        except Exception:
            pass
    return value


def _normalize_list(values: Any) -> List[Dict[str, Any]]:
    if not isinstance(values, list):
        return []
    result = []
    for item in values:
        plain = _to_plain(item)
        if isinstance(plain, dict):
            result.append(plain)
    return result


def _extract_search_results(response: Any) -> List[Dict[str, Any]]:
    """Extract search results from Firecrawl response (multiple shapes)."""
    plain = _to_plain(response)
    if isinstance(plain, dict):
        data = plain.get("data")
        if isinstance(data, list):
            return _normalize_list(data)
        if isinstance(data, dict):
            for key in ("web", "results"):
                found = _normalize_list(data.get(key))
                if found:
                    return found
        for key in ("web", "results"):
            found = _normalize_list(plain.get(key))
            if found:
                return found
    if hasattr(response, "web"):
        return _normalize_list(getattr(response, "web", []))
    return []


def _extract_scrape_payload(scrape_result: Any) -> Dict[str, Any]:
    plain = _to_plain(scrape_result)
    if isinstance(plain, dict):
        nested = plain.get("data")
        if isinstance(nested, dict):
            return nested
        return plain
    return {}


def _clean_base64(text: str) -> str:
    """Remove inline base64 images to reduce token count."""
    text = re.sub(r'\(data:image/[^;]+;base64,[A-Za-z0-9+/=]+\)', '[IMAGE]', text)
    text = re.sub(r'data:image/[^;]+;base64,[A-Za-z0-9+/=]+', '[IMAGE]', text)
    return text


# ═══════════════════════════════════════════════════════════════════════════════
# 8. Core tool functions
# ═══════════════════════════════════════════════════════════════════════════════

def web_search_tool(query: str, limit: int = 5) -> str:
    """Search the web.  Returns JSON: {success, data: {web: [{title, url, description, position}]}}"""
    try:
        backend = _get_backend()

        if backend == "parallel":
            data = _parallel_search(query, limit)
        elif backend == "exa":
            data = _exa_search(query, limit)
        elif backend == "tavily":
            logger.info("Tavily search: '%s' (limit=%d)", query, limit)
            raw = _tavily_request("search", {
                "query": query,
                "max_results": min(limit, 20),
                "include_raw_content": False,
                "include_images": False,
            })
            data = _normalize_tavily_search(raw)
        else:
            logger.info("Firecrawl search: '%s' (limit=%d)", query, limit)
            response = _get_firecrawl_client().search(query=query, limit=limit)
            web_results = _extract_search_results(response)
            data = {"success": True, "data": {"web": web_results}}

        count = len(data.get("data", {}).get("web", []))
        logger.info("Found %d search result(s)", count)
        return json.dumps(data, indent=2, ensure_ascii=False)

    except Exception as e:
        logger.error("Search error: %s", e)
        return json.dumps({"success": False, "error": str(e)}, ensure_ascii=False)


async def web_extract_tool(
    urls: List[str],
    *,
    use_llm: bool = True,
    min_length: int = DEFAULT_MIN_LENGTH,
) -> str:
    """Extract content from URLs.  Returns JSON: {results: [{url, title, content, error?}]}"""
    try:
        logger.info("Extracting %d URL(s)", len(urls))

        # SSRF filter
        safe_urls = []
        blocked = []
        for u in urls:
            if is_safe_url(u):
                safe_urls.append(u)
            else:
                blocked.append({
                    "url": u, "title": "", "content": "",
                    "error": "Blocked: URL targets a private/internal network address",
                })

        if not safe_urls:
            return json.dumps({"results": blocked}, indent=2, ensure_ascii=False)

        backend = _get_backend()

        # Dispatch to backend
        if backend == "parallel":
            results = await _parallel_extract(safe_urls)
        elif backend == "exa":
            results = _exa_extract(safe_urls)
        elif backend == "tavily":
            logger.info("Tavily extract: %d URL(s)", len(safe_urls))
            raw = _tavily_request("extract", {"urls": safe_urls, "include_images": False})
            results = _normalize_tavily_documents(raw, fallback_url=safe_urls[0])
        else:
            # Firecrawl — scrape each URL individually
            results = []
            for url in safe_urls:
                try:
                    logger.info("Scraping: %s", url)
                    scrape_result = await asyncio.wait_for(
                        asyncio.to_thread(
                            _get_firecrawl_client().scrape,
                            url=url,
                            formats=["markdown", "html"],
                        ),
                        timeout=60,
                    )
                    payload = _extract_scrape_payload(scrape_result)
                    metadata = payload.get("metadata", {})
                    if not isinstance(metadata, dict):
                        metadata = _to_plain(metadata) if hasattr(metadata, "model_dump") else {}
                    title = metadata.get("title", "")
                    final_url = metadata.get("sourceURL", url)
                    content = payload.get("markdown") or payload.get("html") or ""
                    results.append({
                        "url": final_url, "title": title,
                        "content": content, "raw_content": content,
                        "metadata": metadata,
                    })
                except asyncio.TimeoutError:
                    logger.warning("Scrape timed out for %s", url)
                    results.append({"url": url, "title": "", "content": "", "error": "Timed out after 60s"})
                except Exception as e:
                    logger.warning("Scrape failed for %s: %s", url, e)
                    results.append({"url": url, "title": "", "content": "", "error": str(e)})

        results = blocked + results

        # ── LLM summarisation ──
        if use_llm and _llm_available():
            logger.info("Processing with LLM (parallel)...")

            async def _process_one(r: dict) -> dict:
                raw = r.get("raw_content") or r.get("content") or ""
                if not raw:
                    return r
                processed = await _summarise_content(raw, r.get("url", ""), r.get("title", ""), min_length)
                if processed:
                    r["raw_content"] = raw
                    r["content"] = processed
                return r

            tasks = [_process_one(r) for r in results]
            results = await asyncio.gather(*tasks)

        # Trim output fields
        trimmed = [{
            "url": r.get("url", ""),
            "title": r.get("title", ""),
            "content": r.get("content", ""),
            **({"error": r["error"]} if r.get("error") else {}),
        } for r in results]

        result_json = json.dumps({"results": trimmed}, indent=2, ensure_ascii=False)
        result_json = _clean_base64(result_json)
        return result_json

    except Exception as e:
        logger.error("Extract error: %s", e)
        return json.dumps({"results": [{"url": "", "title": "", "content": "", "error": str(e)}]}, ensure_ascii=False)


async def web_crawl_tool(
    url: str,
    instructions: str = "",
    depth: str = "basic",
    use_llm: bool = True,
    min_length: int = DEFAULT_MIN_LENGTH,
) -> str:
    """Crawl a website.  Returns JSON: {results: [{url, title, content, error?}]}"""
    try:
        backend = _get_backend()

        # Normalise URL
        if not url.startswith(("http://", "https://")):
            url = f"https://{url}"

        if not is_safe_url(url):
            return json.dumps({
                "results": [{"url": url, "title": "", "content": "",
                             "error": "Blocked: URL targets a private/internal network address"}]
            }, ensure_ascii=False)

        llm_ok = _llm_available()

        # ── Tavily crawl ──
        if backend == "tavily":
            payload: Dict[str, Any] = {
                "url": url,
                "limit": 20,
                "extract_depth": depth,
            }
            if instructions:
                payload["instructions"] = instructions
            raw = _tavily_request("crawl", payload)
            results = _normalize_tavily_documents(raw, fallback_url=url)

            if use_llm and llm_ok:
                async def _proc(r: dict) -> dict:
                    content = r.get("content", "")
                    if not content:
                        return r
                    processed = await _summarise_content(content, r.get("url", ""), r.get("title", ""), min_length)
                    if processed:
                        r["raw_content"] = content
                        r["content"] = processed
                    return r

                tasks = [_proc(r) for r in results]
                results = await asyncio.gather(*tasks)

            trimmed = [{
                "url": r.get("url", ""),
                "title": r.get("title", ""),
                "content": r.get("content", ""),
                **({"error": r["error"]} if r.get("error") else {}),
            } for r in results]
            return json.dumps({"results": trimmed}, indent=2, ensure_ascii=False)

        # ── Firecrawl crawl ──
        logger.info("Firecrawl crawl: %s (depth=%s)", url, depth)
        try:
            crawl_result = _get_firecrawl_client().crawl(
                url=url,
                limit=20,
                scrape_options={"formats": ["markdown"]},
            )
        except Exception as e:
            logger.error("Crawl failed: %s", e)
            return json.dumps({"results": [{"url": url, "title": "", "content": "", "error": str(e)}]}, ensure_ascii=False)

        pages: List[Dict[str, Any]] = []
        data_list = getattr(crawl_result, "data", None) or []
        if isinstance(crawl_result, dict):
            data_list = crawl_result.get("data", [])

        for item in data_list:
            if hasattr(item, "model_dump"):
                d = item.model_dump()
            elif hasattr(item, "__dict__"):
                d = {k: v for k, v in item.__dict__.items() if not k.startswith("_")}
            elif isinstance(item, dict):
                d = item
            else:
                continue

            content = d.get("markdown") or d.get("html") or ""
            metadata = d.get("metadata", {})
            if not isinstance(metadata, dict):
                metadata = _to_plain(metadata) if hasattr(metadata, "model_dump") else {}
            page_url = metadata.get("sourceURL", metadata.get("url", url))
            title = metadata.get("title", "")

            pages.append({
                "url": page_url, "title": title,
                "content": content, "raw_content": content,
                "metadata": metadata,
            })

        logger.info("Crawled %d page(s)", len(pages))

        if use_llm and llm_ok:
            async def _proc_page(p: dict) -> dict:
                content = p.get("content", "")
                if not content:
                    return p
                processed = await _summarise_content(content, p.get("url", ""), p.get("title", ""), min_length)
                if processed:
                    p["raw_content"] = content
                    p["content"] = processed
                return p

            tasks = [_proc_page(p) for p in pages]
            pages = await asyncio.gather(*tasks)

        trimmed = [{
            "url": p.get("url", ""),
            "title": p.get("title", ""),
            "content": p.get("content", ""),
        } for p in pages]
        return json.dumps({"results": trimmed}, indent=2, ensure_ascii=False)

    except Exception as e:
        logger.error("Crawl error: %s", e)
        return json.dumps({"results": [{"url": url, "title": "", "content": "", "error": str(e)}]}, ensure_ascii=False)


# ═══════════════════════════════════════════════════════════════════════════════
# 9. CLI entry point
# ═══════════════════════════════════════════════════════════════════════════════

def _read_input() -> dict:
    """Read JSON input from stdin or first positional arg."""
    if not sys.stdin.isatty():
        raw = sys.stdin.read().strip()
        if raw:
            return json.loads(raw)
    if len(sys.argv) > 2:
        # Fallback: second positional arg is the JSON payload
        return json.loads(sys.argv[2])
    return {}


async def main() -> None:
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        print(__doc__)
        sys.exit(0)

    command = sys.argv[1]
    input_data = _read_input()

    if command == "search":
        query = input_data.get("query", "")
        if not query:
            print(json.dumps({"success": False, "error": "Missing required parameter: query"}))
            sys.exit(1)
        limit = int(input_data.get("limit", 5))
        result = web_search_tool(query, limit)
        print(result)

    elif command == "extract":
        urls = input_data.get("urls", [])
        if not urls:
            print(json.dumps({"results": [{"url": "", "title": "", "content": "", "error": "Missing required parameter: urls"}]}))
            sys.exit(1)
        if isinstance(urls, str):
            urls = [urls]
        urls = urls[:5]
        use_llm = input_data.get("use_llm", True)
        result = await web_extract_tool(urls, use_llm=use_llm)
        print(result)

    elif command == "crawl":
        url = input_data.get("url", "")
        if not url:
            print(json.dumps({"results": [{"url": "", "title": "", "content": "", "error": "Missing required parameter: url"}]}))
            sys.exit(1)
        instructions = input_data.get("instructions", "")
        depth = input_data.get("depth", "basic")
        use_llm = input_data.get("use_llm", True)
        result = await web_crawl_tool(url, instructions=instructions, depth=depth, use_llm=use_llm)
        print(result)

    else:
        print(json.dumps({"error": f"Unknown command: {command}.  Use: search | extract | crawl"}))
        sys.exit(1)


if __name__ == "__main__":
    asyncio.run(main())
