import { describe, expect, it } from "vitest";
import { ALERTS_ROUTE, notificationBody, notificationUrl } from "./notify";

const O = "https://app.example";

describe("notification deep links", () => {
  it("opens the trade or plan linked in the text", () => {
    expect(notificationUrl({ body: "BTC short closed (main). Write two lines.\nhttps://app.example/#trades/t/3/BTC/short/1700000000000" }, O)).toBe(
      "/#trades/t/3/BTC/short/1700000000000",
    );
    expect(notificationUrl({ body: "Plan it\nhttps://other.host:8443/#live/plan/3/BTC/short/1700000000000" }, O)).toBe("/#live/plan/3/BTC/short/1700000000000");
  });

  it("prefers an explicit url, and only the app's own routes", () => {
    expect(notificationUrl({ url: "/#trades/t/1/ETH/long/5" }, O)).toBe("/#trades/t/1/ETH/long/5");
    expect(notificationUrl({ url: "#live/alerts" }, O)).toBe("/#live/alerts");
    expect(notificationUrl({ url: "javascript:alert(1)" }, O)).toBe(ALERTS_ROUTE);
    expect(notificationUrl({ url: "https://evil.example/phish" }, O)).toBe(ALERTS_ROUTE);
    expect(notificationUrl({ url: "/#unknown/page" }, O)).toBe(ALERTS_ROUTE);
  });

  it("alerts without a link open the alert log", () => {
    expect(notificationUrl({ title: "Rule broken", body: "No stop on BTC long for 5 min" }, O)).toBe(ALERTS_ROUTE);
    expect(notificationUrl({}, O)).toBe(ALERTS_ROUTE);
  });

  it("shows the text without the trailing link", () => {
    expect(notificationBody({ body: "Closed.\nhttps://app.example/#trades/t/3/BTC/short/1" })).toBe("Closed.");
    expect(notificationBody({ body: "https://app.example/#live" })).toBe("https://app.example/#live");
    expect(notificationBody({ body: "No link" })).toBe("No link");
  });
});
