export interface BlockedRequestEntry {
  domain: string;
  reason: string;
  blocked_at: number;
}

export interface PrivacyFilterSettings {
  enabled: boolean;
  custom_blocked_domains: string[];
}

export interface PrivacyBlockStats {
  enabled: boolean;
  blocked_total: number;
  builtin_rule_count: number;
  custom_domains: string[];
  recent_blocked: BlockedRequestEntry[];
}

export interface DiscordRpcSettings {
  enabled: boolean;
  client_id: string;
  show_timestamps: boolean;
}

export interface DiscordActivity {
  details: string;
  state: string | null;
  large_text: string | null;
  large_image?: string | null;
  small_image?: string | null;
  small_text?: string | null;
  start_timestamp: number | null;
  end_timestamp: number | null;
}

export interface DiscordRpcStatus {
  enabled: boolean;
  connected: boolean;
  client_id: string;
  show_timestamps: boolean;
  current_activity: DiscordActivity | null;
  last_error: string | null;
}
