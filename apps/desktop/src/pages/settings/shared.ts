import type { DohProvider, DohSettings } from "@/types/catalog";

export const LANGUAGE_OPTIONS = [
  { value: "en-US", label: "English (US)" },
  { value: "id-ID", label: "Indonesian" },
  { value: "ja-JP", label: "Japanese" },
  { value: "ko-KR", label: "Korean" },
  { value: "es-ES", label: "Spanish" },
  { value: "fr-FR", label: "French" },
  { value: "de-DE", label: "German" },
];

export const DOH_PROVIDER_OPTIONS: Array<{ value: DohProvider; label: string; url: string | null }> = [
  { value: "cloudflare", label: "Cloudflare (1.1.1.1)", url: "https://1.1.1.1/dns-query" },
  { value: "google", label: "Google (8.8.8.8)", url: "https://8.8.8.8/dns-query" },
  { value: "quad9", label: "Quad9 (9.9.9.9)", url: "https://9.9.9.9:5053/dns-query" },
  { value: "adguard", label: "AdGuard DNS (94.140.14.14)", url: "https://94.140.14.14/dns-query" },
  { value: "custom", label: "Custom HTTPS resolver", url: null },
];

export const DEFAULT_DOH: DohSettings = {
  enabled: false,
  provider: "cloudflare",
  custom_url: "",
};

export function resolveDisplayEndpoint(settings: DohSettings): string | null {
  if (!settings.enabled) {
    return null;
  }
  if (settings.provider === "custom") {
    return settings.custom_url.trim() || null;
  }
  return DOH_PROVIDER_OPTIONS.find((p) => p.value === settings.provider)?.url ?? null;
}

export const controlClass =
  "h-10 w-full max-w-sm rounded-[4px] border border-white/10 bg-surface px-3 text-[15px] text-ink focus:border-brass focus:outline-none";

export function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
