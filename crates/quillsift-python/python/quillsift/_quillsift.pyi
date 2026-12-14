import os
from typing import Any, Dict, List, Literal, Optional, Union

__version__: str

def fetch(
    url: str,
    *,
    format: Literal["markdown", "text", "json"] = "markdown",
    allow_private: bool = False,
    content: Literal["main", "full"] = "main",
) -> Union[str, Dict[str, Any]]: ...

def parse_html(
    html: str,
    *,
    base_url: str = "https://quillsift.local/",
    format: Literal["markdown", "text", "json"] = "markdown",
    content: Literal["main", "full"] = "main",
) -> Union[str, Dict[str, Any]]: ...

def extract(
    url: str,
    schema: Union[str, Dict[str, Any]],
    *,
    provider: Literal["openai", "ollama"] = "openai",
    base_url: Optional[str] = None,
    model: str,
    api_key_env: str = "OPENAI_API_KEY",
    allow_private: bool = False,
    max_attempts: int = 3,
    temperature: float = 0.0,
    max_input_chars: int = 100000,
    provenance: bool = False,
    content: Literal["main", "full"] = "main",
    cache: Optional[Union[str, "os.PathLike[str]"]] = None,
    refresh: bool = False,
) -> Dict[str, Any]: ...

def extract_html(
    html: str,
    schema: Union[str, Dict[str, Any]],
    *,
    page_url: str,
    provider: Literal["openai", "ollama"] = "openai",
    base_url: Optional[str] = None,
    model: str,
    api_key_env: str = "OPENAI_API_KEY",
    allow_private: bool = False,
    max_attempts: int = 3,
    temperature: float = 0.0,
    max_input_chars: int = 100000,
    provenance: bool = False,
    content: Literal["main", "full"] = "main",
    fetched_at_ms: Optional[int] = None,
    http_status: Optional[int] = None,
    cache: Optional[Union[str, "os.PathLike[str]"]] = None,
    refresh: bool = False,
) -> Dict[str, Any]: ...

def extract_changed(
    snapshot_store: Union[str, "os.PathLike[str]"],
    schema: Union[str, Dict[str, Any]],
    *,
    cache: Union[str, "os.PathLike[str]"],
    run: str = "latest",
    provider: Literal["openai", "ollama"] = "openai",
    base_url: Optional[str] = None,
    model: str,
    api_key_env: str = "OPENAI_API_KEY",
    allow_private: bool = False,
    max_attempts: int = 3,
    temperature: float = 0.0,
    max_input_chars: int = 100000,
    content: Literal["main", "full"] = "main",
    refresh: bool = False,
    concurrency: int = 4,
) -> Dict[str, Any]: ...

def purge_extractions(
    cache: Union[str, "os.PathLike[str]"],
    url: str,
) -> Dict[str, Any]: ...

def extraction_history(
    cache: Union[str, "os.PathLike[str]"],
    url: str,
    *,
    schema: Optional[Union[str, Dict[str, Any]]] = None,
) -> List[Dict[str, Any]]: ...

def diff_extractions(
    snapshot_store: Union[str, "os.PathLike[str]"],
    *,
    cache: Union[str, "os.PathLike[str]"],
    before: str = "previous",
    after: str = "latest",
    schema: Optional[Union[str, Dict[str, Any]]] = None,
    include_unchanged: bool = False,
) -> Dict[str, Any]: ...

# Legacy bounded crawl; prefer MudFish for new crawling and JS rendering.
def crawl(
    url: str,
    *,
    max_depth: int = 1,
    max_pages: int = 50,
    same_origin: bool = True,
    respect_robots: bool = True,
    crawl_delay_ms: Optional[int] = None,
    concurrency: int = 4,
    allow_private: bool = False,
) -> Dict[str, Any]: ...
