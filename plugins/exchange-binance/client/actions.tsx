// A Binance account card's extra buttons: the full history download (Binance prepares yearly files) and the
// import of history files exported from the website. Both are sync.history's routes on the account.
import { useT } from "@sealpilot/plugin-client";
import { BusyLabel } from "@sealpilot/ui";
import type { ChangeEvent } from "react";
import type { ActionsProps } from "../../exchange-common/client/kit";

async function post(url: string, body?: FormData): Promise<Record<string, unknown>> {
  const r = await fetch(url, { method: "POST", body, credentials: "same-origin" });
  const v = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) throw new Error(typeof v.error === "string" ? v.error : r.statusText);
  return v;
}

export function BinanceActions({ account: a, run, setMsg }: ActionsProps) {
  const t = useT();
  const history = () => {
    if (confirm(t("fullHistoryConfirm"))) run(() => post(`/api/accounts/${a.id}/history-download`));
  };
  const upload = (e: ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (!files?.length) return;
    const fd = new FormData();
    for (const f of Array.from(files)) fd.append("file", f, f.name);
    e.target.value = "";
    run(async () => {
      const body = await post(`/api/accounts/${a.id}/import`, fd);
      setMsg(t("imported", { f: Number(body.new_fills), i: Number(body.new_income) }));
    });
  };
  return (
    <>
      <button className="secondary" onClick={history} disabled={a.history_running} aria-busy={a.history_running}>
        <BusyLabel state={a.history_running ? "busy" : "idle"} busyText={t("historyRunning")}>
          {t("fullHistory")}
        </BusyLabel>
      </button>
      <label className="link-file secondary-like" title={t("importHint")}>
        {t("importFiles")}
        <input type="file" accept=".zip,.csv" multiple onChange={upload} hidden />
      </label>
    </>
  );
}
