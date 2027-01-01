import { lazy, Suspense, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ErrorBoundary } from "./ErrorBoundary";
import { api } from "@/lib/ipc";

function ThrowingChild({
  shouldThrow,
  message = "Simulated render failure",
}: {
  shouldThrow: boolean;
  message?: string;
}) {
  if (shouldThrow) {
    throw new Error(message);
  }
  return <div>Healthy child content</div>;
}

describe("ErrorBoundary (#116)", () => {
  beforeEach(() => {
    vi.spyOn(console, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders children normally when no error occurs", () => {
    render(
      <ErrorBoundary variant="route">
        <ThrowingChild shouldThrow={false} />
      </ErrorBoundary>,
    );

    expect(screen.getByText("Healthy child content")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("catches render errors in root variant and recovers on in-place retry", () => {
    let shouldThrow = true;

    function ControlledChild() {
      if (shouldThrow) {
        throw new Error("Root render\ncrashed\tbadly");
      }
      return <div>Recovered root content</div>;
    }

    const onError = vi.fn();
    const onReset = vi.fn();

    render(
      <ErrorBoundary
        variant="root"
        resetLabel="Reload App"
        retryLabel="Try Again"
        onReset={onReset}
        onError={onError}
      >
        <ControlledChild />
      </ErrorBoundary>,
    );

    const alert = screen.getByRole("alert");
    expect(alert).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "Streambert encountered an unexpected error" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Root render crashed badly")).toBeInTheDocument();
    expect(onError).toHaveBeenCalledTimes(1);

    shouldThrow = false;
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));

    expect(onReset).not.toHaveBeenCalled();
    expect(screen.getByText("Recovered root content")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("isolates route errors while keeping sibling app shell visible and resets via Back to Home or resetKeys", () => {
    function RouteShell() {
      const [route, setRoute] = useState<"home" | "explore" | "library">("explore");

      return (
        <div>
          <header>
            <button type="button" onClick={() => setRoute("library")}>
              Go Library
            </button>
          </header>
          <ErrorBoundary
            variant="route"
            resetLabel={route === "home" ? "Try Again" : "Back to Home"}
            resetKeys={[route]}
            onReset={() => setRoute("home")}
          >
            {route === "explore" ? (
              <ThrowingChild shouldThrow={true} message="Explore page exploded" />
            ) : (
              <div>Active route: {route}</div>
            )}
          </ErrorBoundary>
        </div>
      );
    }

    render(<RouteShell />);

    expect(screen.getByRole("button", { name: "Go Library" })).toBeInTheDocument();
    expect(screen.getByText("This view ran into a problem")).toBeInTheDocument();
    expect(screen.getByText("Explore page exploded")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Back to Home" }));
    expect(screen.getByText("Active route: home")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("automatically resets error state when resetKeys change", () => {
    function RouteSwitcher() {
      const [routeKey, setRouteKey] = useState("broken");

      return (
        <div>
          <button type="button" onClick={() => setRouteKey("healthy")}>
            Switch View
          </button>
          <ErrorBoundary variant="route" resetKeys={[routeKey]}>
            <ThrowingChild shouldThrow={routeKey === "broken"} message="Broken view" />
          </ErrorBoundary>
        </div>
      );
    }

    render(<RouteSwitcher />);

    expect(screen.getByText("Broken view")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Switch View" }));

    expect(screen.getByText("Healthy child content")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("catches lazy chunk load rejections inside Suspense", async () => {
    const FailingLazyPage = lazy(() =>
      Promise.reject(new Error("Failed to fetch dynamically imported module")),
    );

    render(
      <ErrorBoundary variant="route" resetLabel="Back to Home" onReset={vi.fn()}>
        <Suspense fallback={<div>Loading view...</div>}>
          <FailingLazyPage />
        </Suspense>
      </ErrorBoundary>,
    );

    expect(
      await screen.findByText("Failed to fetch dynamically imported module"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Back to Home" })).toBeInTheDocument();
  });

  it("renders modal alertdialog fallback and closes on Close Player or Escape", () => {
    const onClose = vi.fn();

    render(
      <ErrorBoundary variant="modal" resetLabel="Close Player" onReset={onClose}>
        <ThrowingChild shouldThrow={true} message="Player state crashed" />
      </ErrorBoundary>,
    );

    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(screen.getByText("Video player encountered an error")).toBeInTheDocument();
    expect(screen.getByText("Player state crashed")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes modal fallback when Close Player button is clicked", () => {
    const onClose = vi.fn();

    render(
      <ErrorBoundary variant="modal" resetLabel="Close Player" onReset={onClose}>
        <ThrowingChild shouldThrow={true} message="Modal button close test" />
      </ErrorBoundary>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Close Player" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("exports diagnostic logs and shows saved path or error feedback", async () => {
    const exportSpy = vi
      .spyOn(api, "exportDiagnosticLogs")
      .mockResolvedValueOnce({
        logs_text: "2026-12-10T00:00:00Z INFO ok",
        saved_path: "C:\\Users\\Demo\\logs\\diag.log",
        file_name: "diag.log",
        logs_dir: "C:\\Users\\Demo\\logs",
        file_count: 1,
        line_count: 1,
      })
      .mockRejectedValueOnce(new Error("Disk full"));

    const originalCreateObjectURL = URL.createObjectURL;
    const originalRevokeObjectURL = URL.revokeObjectURL;
    const createObjectURLMock = vi.fn(() => "blob:diag-log");
    const revokeObjectURLMock = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: createObjectURLMock,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      writable: true,
      value: revokeObjectURLMock,
    });

    try {
      render(
        <ErrorBoundary variant="root">
          <ThrowingChild shouldThrow={true} />
        </ErrorBoundary>,
      );

      fireEvent.click(screen.getByRole("button", { name: "Export Diagnostic Logs" }));

      expect(
        await screen.findByText("Diagnostic logs saved to C:\\Users\\Demo\\logs\\diag.log"),
      ).toBeInTheDocument();
      expect(exportSpy).toHaveBeenCalledTimes(1);
      expect(createObjectURLMock).toHaveBeenCalledTimes(1);
      expect(revokeObjectURLMock).not.toHaveBeenCalled();
      await waitFor(
        () => {
          expect(revokeObjectURLMock).toHaveBeenCalledWith("blob:diag-log");
        },
        { timeout: 1500 },
      );

      fireEvent.click(screen.getByRole("button", { name: "Export Diagnostic Logs" }));

      await waitFor(() => {
        expect(
          screen.getByText("Failed to export diagnostic logs: Disk full"),
        ).toBeInTheDocument();
      });
    } finally {
      Object.defineProperty(URL, "createObjectURL", {
        configurable: true,
        writable: true,
        value: originalCreateObjectURL,
      });
      Object.defineProperty(URL, "revokeObjectURL", {
        configurable: true,
        writable: true,
        value: originalRevokeObjectURL,
      });
    }
  });
});
