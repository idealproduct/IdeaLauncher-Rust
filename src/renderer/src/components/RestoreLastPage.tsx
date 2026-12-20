import { useEffect, useRef } from "react";
import { useLocation, useNavigate } from "react-router-dom";

const STORAGE_KEY = "idealauncher.lastPage";
const PAGES = ["/", "/instances", "/discover", "/downloads", "/settings"];

/** The top-level page of a path ("/instances/abc" → "/instances"), if known. */
function topLevelPage(pathname: string): string | undefined {
  const page = `/${pathname.split("/")[1] ?? ""}`;
  return PAGES.includes(page) ? page : undefined;
}

/**
 * Reopens the launcher on the page it was closed on, and remembers the
 * current page as the user moves around. Render inside the router, after
 * <App /> so its redirects run first.
 */
export default function RestoreLastPage(): null {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const restored = useRef(false);

  useEffect(() => {
    if (!restored.current) {
      restored.current = true;
      if (pathname === "/") {
        let saved: string | null = null;
        try {
          saved = localStorage.getItem(STORAGE_KEY);
        } catch {
          // Storage unavailable: start on the default page.
        }
        if (saved && saved !== "/" && PAGES.includes(saved)) {
          navigate(saved, { replace: true });
          return;
        }
      }
    }
    const page = topLevelPage(pathname);
    if (!page) return;
    try {
      localStorage.setItem(STORAGE_KEY, page);
    } catch {
      // Not critical.
    }
  }, [pathname, navigate]);

  return null;
}
