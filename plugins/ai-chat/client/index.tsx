// Browser part of ai.chat (问答): the AI page's first tab, and the feature's switch in the AI settings.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { Chat } from "../../ai-all/client/chat";
import { FeatureRow, FeatureTab, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";

function AskTab() {
  const t = useT();
  return (
    <FeatureTab off={{ text: t("aiAskOff") }}>
      <Chat path="/p/ai.chat/ask" storageKey="sealpilot.chat" />
    </FeatureTab>
  );
}

export default definePlugin({
  id: "ai.chat",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "ai.tab", key: "ask", order: 10 }, AskTab);
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 10 }, (p) => <FeatureRow name="ask" {...p} />);
  },
});
