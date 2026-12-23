import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { Flash } from "./motion";

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("Flash", () => {
  it("ignores sub-precision value changes when displayed text is unchanged", () => {
    const el = document.createElement("div");
    const root = createRoot(el);
    act(() => {
      root.render(<Flash value={100.001}>{"100.00"}</Flash>);
    });
    const span = () => el.firstElementChild as HTMLSpanElement;
    expect(span().className).toBe("sp-flash");

    // Numeric value changes, formatted text stays identical: no flash class added.
    act(() => {
      root.render(<Flash value={100.004}>{"100.00"}</Flash>);
    });
    expect(span().className).toBe("sp-flash");

    // Formatted text changes: flashes up.
    act(() => {
      root.render(<Flash value={100.01}>{"100.01"}</Flash>);
    });
    expect(span().className).toContain("sp-flash-up");

    // Formatted text drops: flashes down.
    act(() => {
      root.render(<Flash value={99.99}>{"99.99"}</Flash>);
    });
    expect(span().className).toContain("sp-flash-down");

    act(() => root.unmount());
  });
});
