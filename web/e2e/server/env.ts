// What the server target's global setup started, as the tests see it (passed through the environment).
export const serverUrl = () => need("E2E_SERVER_URL");
export const setupToken = () => need("E2E_SETUP_TOKEN");
export const mockUrl = () => need("E2E_MOCK_URL");
export const PASSWORD = "e2e long enough password";

function need(k: string): string {
  const v = process.env[k];
  if (!v) throw new Error(`${k} is not set: run the server target through e2e/server.config.ts`);
  return v;
}

export type MockRequest = { method: string; url: string; body: string; /** The Bybit API key it was signed with. */ key?: string };

/** The requests the mock HTTP server has seen so far. */
export async function mockRequests(): Promise<MockRequest[]> {
  const r = await fetch(`${mockUrl()}/__requests`);
  return (await r.json()) as MockRequest[];
}
