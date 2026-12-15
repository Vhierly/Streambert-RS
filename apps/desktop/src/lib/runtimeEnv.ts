export function hasDemoQueryFlag(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const params = new URLSearchParams(window.location.search);
  return params.get("demo") === "1";
}

export function hasLiveProxyQueryFlag(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const params = new URLSearchParams(window.location.search);
  return params.get("liveProxy") === "1";
}

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const win = window as unknown as Record<string, unknown>;
  return "__TAURI_INTERNALS__" in win || "__TAURI__" in win;
}

export function isLiveProxyMode(): boolean {
  return !isTauriRuntime() && hasLiveProxyQueryFlag();
}
