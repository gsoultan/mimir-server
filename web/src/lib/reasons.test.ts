import { describe, expect, test } from "bun:test";
import { reasonText, wordPart } from "./reasons";

describe("reasons", () => {
  test("words parts like the server", () => {
    const most = {
      code: "offer.most",
      items: [
        { code: "offer.item", values: { product: "Oil", n: "9", total: "9" } },
        { code: "offer.item", values: { product: "Sugar", n: "6", total: "9" } },
      ],
      parts: { who: { code: "who.kind_near", values: { group: "warung", km: "30" } } },
    };
    expect(wordPart(most, "en")).toBe("Most warung customers within 30 km buy these: Oil (9 of 9), Sugar (6 of 9).");
    expect(wordPart({ code: "season", values: { n: "1" } }, "en")).toBe("Season: last year they ordered once in these weeks.");
    expect(wordPart({ code: "stopped", values: { since: "40", gap: "10" } }, "fr")).toBe(wordPart({ code: "stopped", values: { since: "40", gap: "10" } }, "en"));
    expect(wordPart({ code: "new" }, "id")).not.toBe(wordPart({ code: "new" }, "en"));
  });
  test("falls back to the server's text", () => {
    expect(reasonText([], "Due soon.", "en")).toBe("Due soon.");
    expect(reasonText([{ code: "new" }, { code: "target" }], "", "en")).toBe("No orders yet. Big likely order, toward this month's target.");
  });
});
