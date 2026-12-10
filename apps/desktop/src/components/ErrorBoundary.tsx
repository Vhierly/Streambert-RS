import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle, FileText, RotateCcw, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/ipc";

export type ErrorBoundaryVariant = "root" | "route" | "modal";

export interface ErrorBoundaryProps {
  children: ReactNode;
  variant?: ErrorBoundaryVariant;
  title?: string;
  description?: string;
  resetLabel?: string;
  onReset?: () => void;
  retryLabel?: string;
  resetKeys?: readonly unknown[];
  showExportLogs?: boolean;
  onError?: (error: Error, errorInfo: ErrorInfo) => void;
}

interface ErrorBoundaryState {
  error: Error | null;
  exportBusy: boolean;
  exportSavedPath: string | null;
  exportError: string | null;
}

const MAX_ERROR_MESSAGE_LEN = 240;

let nextFallbackId = 0;

function formatSafeErrorMessage(error: Error): string {
  const raw = error.message ? error.message.trim() : "";
  if (!raw) {
    return "Unexpected rendering error.";
  }
  let sanitized = "";
  let prevWasSpace = false;
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    const isControlOrSpace = code <= 0x20 || code === 0x7f;
    if (isControlOrSpace) {
      if (!prevWasSpace && sanitized.length > 0) {
        sanitized += " ";
        prevWasSpace = true;
      }
    } else {
      sanitized += raw[i];
      prevWasSpace = false;
    }
  }
  const trimmed = sanitized.trim();
  if (!trimmed) {
    return "Unexpected rendering error.";
  }
  if (trimmed.length <= MAX_ERROR_MESSAGE_LEN) {
    return trimmed;
  }
  return `${trimmed.slice(0, MAX_ERROR_MESSAGE_LEN - 3).trimEnd()}...`;
}

function haveResetKeysChanged(
  prevKeys: readonly unknown[] | undefined,
  nextKeys: readonly unknown[] | undefined,
): boolean {
  if (prevKeys === nextKeys) {
    return false;
  }
  const prevLen = prevKeys?.length ?? 0;
  const nextLen = nextKeys?.length ?? 0;
  if (prevLen !== nextLen) {
    return true;
  }
  for (let i = 0; i < nextLen; i += 1) {
    if (!Object.is(prevKeys?.[i], nextKeys?.[i])) {
      return true;
    }
  }
  return false;
}

function defaultResetLabel(variant: ErrorBoundaryVariant, hasOnReset: boolean): string {
  if (!hasOnReset) {
    return "Try Again";
  }
  if (variant === "root") {
    return "Reload App";
  }
  if (variant === "modal") {
    return "Close Player";
  }
  return "Back to Home";
}

function defaultTitle(variant: ErrorBoundaryVariant): string {
  if (variant === "root") {
    return "Streambert encountered an unexpected error";
  }
  if (variant === "modal") {
    return "Video player encountered an error";
  }
  return "This view ran into a problem";
}

function defaultDescription(variant: ErrorBoundaryVariant): string {
  if (variant === "root") {
    return "An unexpected display error interrupted the application. Reload the app, retry rendering, or export diagnostic logs.";
  }
  if (variant === "modal") {
    return "Playback stopped unexpectedly. Close the player to continue browsing, retry playback, or export diagnostic logs.";
  }
  return "An unexpected rendering error interrupted this page. Return to Home, retry loading this view, or export diagnostic logs.";
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  private isMounted = false;
  private escapeListenerAttached = false;
  private readonly instanceId: number;

  constructor(props: ErrorBoundaryProps) {
    super(props);
    nextFallbackId += 1;
    this.instanceId = nextFallbackId;
    this.state = {
      error: null,
      exportBusy: false,
      exportSavedPath: null,
      exportError: null,
    };
  }

  static getDerivedStateFromError(error: Error): Partial<ErrorBoundaryState> {
    return {
      error,
      exportBusy: false,
      exportSavedPath: null,
      exportError: null,
    };
  }

  override componentDidMount(): void {
    this.isMounted = true;
    this.syncEscapeListener();
  }

  override componentDidCatch(error: Error, errorInfo: ErrorInfo): void {
    this.props.onError?.(error, errorInfo);
  }

  override componentDidUpdate(prevProps: ErrorBoundaryProps): void {
    if (
      this.state.error !== null &&
      haveResetKeysChanged(prevProps.resetKeys, this.props.resetKeys)
    ) {
      this.resetErrorState();
      return;
    }
    this.syncEscapeListener();
  }

  override componentWillUnmount(): void {
    this.isMounted = false;
    this.detachEscapeListener();
  }

  private readonly handleKeyDown = (event: KeyboardEvent): void => {
    if (event.key !== "Escape") {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    this.handleReset();
  };

  private syncEscapeListener(): void {
    const shouldAttach =
      this.props.variant === "modal" && this.state.error !== null;
    if (shouldAttach && !this.escapeListenerAttached) {
      window.addEventListener("keydown", this.handleKeyDown, true);
      this.escapeListenerAttached = true;
    } else if (!shouldAttach && this.escapeListenerAttached) {
      this.detachEscapeListener();
    }
  }

  private detachEscapeListener(): void {
    if (!this.escapeListenerAttached) {
      return;
    }
    window.removeEventListener("keydown", this.handleKeyDown, true);
    this.escapeListenerAttached = false;
  }

  private resetErrorState(): void {
    this.detachEscapeListener();
    this.setState({
      error: null,
      exportBusy: false,
      exportSavedPath: null,
      exportError: null,
    });
  }

  private readonly handleReset = (): void => {
    this.resetErrorState();
    this.props.onReset?.();
  };

  private readonly handleRetry = (): void => {
    this.resetErrorState();
  };

  private readonly handleExportLogs = async (): Promise<void> => {
    this.setState({
      exportBusy: true,
      exportError: null,
      exportSavedPath: null,
    });

    try {
      const exported = await api.exportDiagnosticLogs();
      if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
        const blob = new Blob([exported.logs_text], { type: "text/plain" });
        const url = URL.createObjectURL(blob);
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = exported.file_name;
        document.body.appendChild(anchor);
        anchor.click();
        anchor.remove();
        URL.revokeObjectURL(url);
      }
      if (this.isMounted) {
        this.setState({ exportSavedPath: exported.saved_path });
      }
    } catch (err) {
      if (this.isMounted) {
        this.setState({
          exportError: err instanceof Error ? err.message : String(err),
        });
      }
    } finally {
      if (this.isMounted) {
        this.setState({ exportBusy: false });
      }
    }
  };

  override render(): ReactNode {
    const { error, exportBusy, exportSavedPath, exportError } = this.state;
    if (!error) {
      return this.props.children;
    }

    const variant = this.props.variant ?? "route";
    const title = this.props.title ?? defaultTitle(variant);
    const description = this.props.description ?? defaultDescription(variant);
    const primaryLabel =
      this.props.resetLabel ??
      defaultResetLabel(variant, Boolean(this.props.onReset));
    const showExportLogs = this.props.showExportLogs ?? true;
    const retryLabel = this.props.retryLabel;
    const safeErrorMessage = formatSafeErrorMessage(error);
    const titleId = `error-boundary-title-${this.instanceId}`;
    const descId = `error-boundary-desc-${this.instanceId}`;

    const containerClassName =
      variant === "root"
        ? "grid min-h-screen place-items-center bg-void px-6 py-12 text-ink"
        : variant === "modal"
          ? "fixed inset-0 z-[9999] grid place-items-center bg-void/95 p-6 text-ink backdrop-blur-sm"
          : "mx-auto flex min-h-[60vh] max-w-2xl items-center justify-center px-6 pt-28 pb-16 text-ink";

    const role = variant === "modal" ? "alertdialog" : "alert";
    const ariaModal = variant === "modal" ? true : undefined;

    return (
      <div
        role={role}
        aria-modal={ariaModal}
        aria-labelledby={titleId}
        aria-describedby={descId}
        className={containerClassName}
      >
        <div className="w-full max-w-lg rounded-[6px] border border-white/[0.08] bg-surface p-6 shadow-2xl">
          <div className="flex items-start justify-between gap-4">
            <div className="flex items-start gap-3">
              <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-[4px] border border-brass/30 bg-brass/10 text-brass">
                <AlertTriangle size={18} aria-hidden="true" />
              </div>
              <div className="min-w-0">
                <h2
                  id={titleId}
                  className="font-display text-[20px] font-bold leading-snug text-ink"
                >
                  {title}
                </h2>
                <p id={descId} className="mt-1.5 text-[14px] text-ink-muted">
                  {description}
                </p>
              </div>
            </div>
            {variant === "modal" ? (
              <button
                type="button"
                aria-label="Close player error dialog"
                onClick={this.handleReset}
                className="shrink-0 rounded-[4px] p-1 text-ink-muted transition-colors hover:bg-white/[0.06] hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
              >
                <X size={16} aria-hidden="true" />
              </button>
            ) : null}
          </div>

          <div className="mt-4 rounded-[4px] border border-white/[0.08] bg-elevated px-3.5 py-2.5">
            <p className="text-[11px] font-semibold uppercase tracking-wider text-ink-muted">
              Error details
            </p>
            <p className="mt-1 break-words font-mono text-[12px] text-ink">
              {safeErrorMessage}
            </p>
          </div>

          <div className="mt-5 flex flex-wrap items-center gap-2.5">
            <Button variant="primary" size="sm" onClick={this.handleReset}>
              {variant === "modal" ? (
                <X size={14} aria-hidden="true" />
              ) : (
                <RotateCcw size={14} aria-hidden="true" />
              )}
              <span>{primaryLabel}</span>
            </Button>

            {retryLabel ? (
              <Button variant="secondary" size="sm" onClick={this.handleRetry}>
                <RotateCcw size={14} aria-hidden="true" />
                <span>{retryLabel}</span>
              </Button>
            ) : null}

            {showExportLogs ? (
              <Button
                variant={retryLabel ? "ghost" : "secondary"}
                size="sm"
                disabled={exportBusy}
                onClick={() => {
                  void this.handleExportLogs();
                }}
              >
                <FileText size={14} aria-hidden="true" />
                <span>{exportBusy ? "Exporting Logs..." : "Export Diagnostic Logs"}</span>
              </Button>
            ) : null}
          </div>

          {exportSavedPath ? (
            <p role="status" className="mt-3 break-all text-[12px] text-emerald-300">
              Diagnostic logs saved to {exportSavedPath}
            </p>
          ) : null}

          {exportError ? (
            <p role="alert" className="mt-3 text-[12px] text-red-300">
              Failed to export diagnostic logs: {exportError}
            </p>
          ) : null}
        </div>
      </div>
    );
  }
}
