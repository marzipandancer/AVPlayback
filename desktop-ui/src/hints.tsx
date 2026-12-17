// Hints and the quick start.
//
// Hints: every control already carries a `title`. Native tooltips are slow
// to appear, can't be switched off, and look different on every system, so
// this layer shows the same text in the app's own bubble, and shows nothing
// when hints are switched off.
//
// Quick start: a short walk across the window for someone who has never
// used the app: add clips, open the output, cue, TAKE. Shown once on first
// run and any time from the footer.

import { useEffect, useLayoutEffect, useState } from "react";

interface Hint {
  text: string;
  rect: DOMRect;
}

export function HintLayer({ enabled }: { enabled: boolean }) {
  const [hint, setHint] = useState<Hint | null>(null);

  useEffect(() => {
    let timer = 0;
    let current: Element | null = null;

    // While the pointer is on a control its `title` is parked in
    // `data-hint`, which stops the native tooltip. It goes back when the
    // pointer leaves, so the page never holds a stale copy.
    const park = (el: Element | null): Element | null => {
      for (let node = el; node && node !== document.body; node = node.parentElement) {
        const title = node.getAttribute("title");
        if (title) {
          node.setAttribute("data-hint", title);
          node.removeAttribute("title");
        }
        if (node.hasAttribute("data-hint")) return node;
      }
      return null;
    };
    const release = () => {
      window.clearTimeout(timer);
      if (current) {
        const text = current.getAttribute("data-hint");
        // Only if the app didn't set a new title in the meantime.
        if (text && !current.getAttribute("title")) current.setAttribute("title", text);
        current.removeAttribute("data-hint");
      }
      current = null;
      setHint(null);
    };
    const over = (e: MouseEvent) => {
      const el = park(e.target instanceof Element ? e.target : null);
      if (el === current) return;
      release();
      current = el;
      if (!el || !enabled) return;
      const text = el.getAttribute("data-hint") ?? "";
      timer = window.setTimeout(() => {
        if (current === el && el.isConnected) setHint({ text, rect: el.getBoundingClientRect() });
      }, 450);
    };
    // A hint is for reading before acting: any action puts it away.
    const hide = () => {
      window.clearTimeout(timer);
      setHint(null);
    };
    document.addEventListener("mouseover", over);
    document.addEventListener("mousedown", hide, true);
    document.addEventListener("keydown", hide, true);
    document.addEventListener("scroll", hide, true);
    document.documentElement.addEventListener("mouseleave", release);
    window.addEventListener("blur", release);
    return () => {
      release();
      document.removeEventListener("mouseover", over);
      document.removeEventListener("mousedown", hide, true);
      document.removeEventListener("keydown", hide, true);
      document.removeEventListener("scroll", hide, true);
      document.documentElement.removeEventListener("mouseleave", release);
      window.removeEventListener("blur", release);
    };
  }, [enabled]);

  if (!hint || !enabled) return null;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const width = Math.min(340, vw - 16);
  const left = Math.min(Math.max(8, hint.rect.left + hint.rect.width / 2 - width / 2), vw - width - 8);
  // Below the control, unless that would run off the bottom.
  const below = hint.rect.bottom < vh - 130;
  return (
    <div
      className="hint-bubble"
      style={{
        left,
        width,
        ...(below ? { top: hint.rect.bottom + 8 } : { bottom: vh - hint.rect.top + 8 }),
      }}
    >
      {hint.text}
    </div>
  );
}

interface Step {
  /** The part of the window this step is about; none = no spotlight. */
  target: string | null;
  title: string;
  body: string;
}

const STEPS: Step[] = [
  {
    target: null,
    title: "Welcome to AVPlayback",
    body: "A playlist of video clips on the left, one clean picture on the output. This takes about a minute. You can run it again any time from Quick Start at the bottom of the window.",
  },
  {
    target: ".playlist-toolbar",
    title: "1 · Add your clips",
    body: "Drop video files anywhere on this window, or click Add Files…. H.264 in an .mp4 or .mov plays on every machine. Formats lists what else plays on this one. A file that won't play turns amber and says why.",
  },
  {
    target: ".launch-row",
    title: "2 · Open the output",
    body: "Launch Output opens the program window on the second display, fullscreen. That window only ever shows picture: no text, no controls. The ⚙ picks a different display, or spans several as one canvas.",
  },
  {
    target: ".clip-list",
    title: "3 · Cue a clip",
    body: "Click a clip to cue it (●). The Up and Down arrows move the cue. Nothing changes on the output yet. Tick ⟳ LOOP on a clip that should repeat until you take the next one.",
  },
  {
    target: ".transport-row",
    title: "4 · TAKE",
    body: "TAKE (Space) puts the cued clip on the output from its start. Pause holds the frame, KILL cuts to black. Double-clicking a clip takes it straight away.",
  },
  {
    target: ".endmode-row",
    title: "5 · When a clip ends",
    body: "Hold stays on the last frame. Black cuts to black. Play Next rolls straight into the next clip. Cue Next loads the next clip and waits for your TAKE.",
  },
  {
    target: ".lock-btn",
    title: "6 · Show Lock",
    body: "Once the show is set, switch Show Lock on. TAKE, Pause, KILL, cueing and audio keep working. Everything that could change the picture by accident (jumps, trims, removing clips, display settings) is blocked until you unlock.",
  },
  {
    target: ".footer-actions",
    title: "That's the whole show",
    body: "Help opens the full guide: backup decks, the web remote, Companion and Stream Deck, hotkeys. Hints shows or hides the pop-up explanations on every control.",
  },
];

export function QuickStart({ onClose }: { onClose: () => void }) {
  const [i, setI] = useState(0);
  const [rect, setRect] = useState<DOMRect | null>(null);
  const step = STEPS[i];
  const last = i === STEPS.length - 1;

  // Follow the target as the window is resized.
  useLayoutEffect(() => {
    const measure = () => {
      const el = step.target ? document.querySelector(step.target) : null;
      setRect(el ? el.getBoundingClientRect() : null);
    };
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, [step.target]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // The tour owns the keyboard: Space must not TAKE behind it.
      e.stopPropagation();
      e.preventDefault();
      if (e.key === "Escape") onClose();
      else if (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ") {
        if (last) onClose();
        else setI((n) => n + 1);
      } else if (e.key === "ArrowLeft") setI((n) => Math.max(0, n - 1));
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [last, onClose]);

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const cardW = Math.min(380, vw - 24);
  // Beside the spotlight where there is room, otherwise in the middle.
  let cardStyle: React.CSSProperties = { left: (vw - cardW) / 2, top: Math.max(24, vh / 2 - 130), width: cardW };
  if (rect) {
    const pad = 14;
    const left = Math.min(Math.max(12, rect.left + rect.width / 2 - cardW / 2), vw - cardW - 12);
    if (rect.bottom + 230 < vh) cardStyle = { left, top: rect.bottom + pad, width: cardW };
    else if (rect.top > 250) cardStyle = { left, bottom: vh - rect.top + pad, width: cardW };
    else {
      // A tall target (the playlist): sit over its lower half.
      cardStyle = { left, top: Math.min(rect.top + rect.height * 0.45, vh - 250), width: cardW };
    }
  }

  return (
    <div className="tour">
      {rect ? (
        <div
          className="tour-spot"
          style={{ left: rect.left - 5, top: rect.top - 5, width: rect.width + 10, height: rect.height + 10 }}
        />
      ) : (
        <div className="tour-dim" />
      )}
      <div className="tour-card" style={cardStyle}>
        <h2>{step.title}</h2>
        <p>{step.body}</p>
        <div className="tour-actions">
          <span className="tour-count">
            {i + 1} of {STEPS.length}
          </span>
          {!last && (
            <button className="btn gray" onClick={onClose}>
              Skip
            </button>
          )}
          {i > 0 && (
            <button className="btn gray" onClick={() => setI(i - 1)}>
              Back
            </button>
          )}
          <button className="btn green" autoFocus onClick={() => (last ? onClose() : setI(i + 1))}>
            {last ? "Done" : "Next"}
          </button>
        </div>
      </div>
    </div>
  );
}
