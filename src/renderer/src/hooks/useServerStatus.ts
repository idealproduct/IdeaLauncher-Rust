import { useCallback, useEffect, useState } from "react";
import type { ServerStatus } from "../../../shared/launcher";

export type ServerPing =
  | { state: "loading"; status?: ServerStatus }
  | { state: "online"; status: ServerStatus; checkedAt: number }
  | { state: "offline"; error: string; checkedAt: number };

// Shared between the home page and the instance page so switching pages does
// not ping the same server again right away.
const FRESH_MS = 30_000;
const cache = new Map<string, ServerPing>();
const inflight = new Map<string, Promise<ServerPing>>();

function pingOnce(address: string): Promise<ServerPing> {
  const running = inflight.get(address);
  if (running) return running;
  const request = window.api
    .pingServer(address)
    .then(
      (status): ServerPing => ({
        state: "online",
        status,
        checkedAt: Date.now(),
      }),
      (error: unknown): ServerPing => ({
        state: "offline",
        error: error instanceof Error ? error.message : String(error),
        checkedAt: Date.now(),
      }),
    )
    .then((result) => {
      cache.set(address, result);
      inflight.delete(address);
      return result;
    });
  inflight.set(address, request);
  return request;
}

/** Server List Ping result for `address` (undefined address: nothing). */
export function useServerStatus(address?: string): {
  ping?: ServerPing;
  refresh: () => void;
} {
  const [ping, setPing] = useState<ServerPing | undefined>(() =>
    address ? cache.get(address) : undefined,
  );
  const [nonce, setNonce] = useState(0);

  useEffect(() => {
    if (!address) {
      setPing(undefined);
      return;
    }
    let active = true;
    const cached = cache.get(address);
    const fresh =
      cached &&
      cached.state !== "loading" &&
      Date.now() - cached.checkedAt < FRESH_MS &&
      nonce === 0;
    if (fresh) {
      setPing(cached);
      return;
    }
    setPing({
      state: "loading",
      status: cached?.state === "online" ? cached.status : undefined,
    });
    void pingOnce(address).then((result) => {
      if (active) setPing(result);
    });
    return () => {
      active = false;
    };
  }, [address, nonce]);

  const refresh = useCallback(() => {
    if (address) cache.delete(address);
    setNonce((n) => n + 1);
  }, [address]);

  return { ping, refresh };
}
