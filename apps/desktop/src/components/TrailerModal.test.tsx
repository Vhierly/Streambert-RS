import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { DEMO_MOVIES } from "../lib/demoData";
import { DetailPage } from "../pages/DetailPage";
import { TrailerModal } from "./TrailerModal";

describe("TrailerModal & Demo Trailer Integration", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders YouTube nocookie embed for valid keys and opens safely with noopener,noreferrer", () => {
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    render(
      <TrailerModal
        open={true}
        onOpenChange={vi.fn()}
        title="Dune: Part Two"
        youtubeKey="Way9Dexny3w"
      />,
    );

    const iframe = screen.getByTitle("Dune: Part Two official trailer");
    expect(iframe).toHaveAttribute(
      "src",
      "https://www.youtube-nocookie.com/embed/Way9Dexny3w?autoplay=1&rel=0",
    );

    fireEvent.click(screen.getByRole("button", { name: /YouTube/i }));
    expect(openSpy).toHaveBeenCalledWith(
      "https://www.youtube.com/watch?v=Way9Dexny3w",
      "_blank",
      "noopener,noreferrer",
    );
  });

  it("rejects malformed or injection-like youtubeKey values without rendering an iframe", () => {
    render(
      <TrailerModal
        open={true}
        onOpenChange={vi.fn()}
        title="Malicious Test"
        youtubeKey={'bad/../../key?foo=1'}
      />,
    );

    expect(screen.queryByTitle(/official trailer/i)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /YouTube/i })).not.toBeInTheDocument();
    expect(screen.getByText(/No YouTube trailer key available/i)).toBeInTheDocument();
  });

  it("shows Trailer button on DetailPage in Demo Mode", async () => {
    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const trailerBtn = await screen.findByRole("button", { name: /Trailer/i });
    fireEvent.click(trailerBtn);
    expect(
      await screen.findByTitle("Dune: Part Two official trailer"),
    ).toBeInTheDocument();
  });
});
