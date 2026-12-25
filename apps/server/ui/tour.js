// ---- First-run tour (issue #598) --------------------------------------------
//
// A short walk through the important parts of the dashboard, one step at a
// time. It opens on its own exactly once per install: enterDashboard() calls
// maybeStartFirstRunTour(), which checks get_settings().tour_seen and records
// mark_tour_seen as soon as the tour opens, so closing the app mid-tour does
// not bring it back. New installs therefore see it after setup, and existing
// installs see it once after updating (their settings.json predates the flag).
// The About page's "Take the tour" button replays it any time.
//
// Markup: #tourBackdrop in index.html — a dimmed overlay, a highlight ring
// (#tourSpotlight) moved over the current step's target, and a dialog card
// (#tourCard, role="dialog" aria-modal="true") with Skip, Back and Next.
// Keyboard: Escape skips, Left/Right arrows move between steps, and Tab stays
// inside the card. Movement honours prefers-reduced-motion (style.css).

const TOUR_STEPS = [
  {
    target: null,
    icon: "bi-stars",
    title: "Welcome to SWARM",
    body: "Here's a quick look around. It takes about a minute, and you can skip it at any time.",
  },
  {
    target: "#tabBtn-media",
    icon: "bi-collection-play",
    title: "Media",
    body: "Browse your library, fix a title or its artwork, and scan for new files.",
  },
  {
    target: "#tabBtn-swarm",
    icon: "bi-diagram-3",
    title: "My Devices",
    body: "Add a device by entering the code it shows, and see every device that can watch.",
  },
  {
    target: "#tabBtn-settings",
    icon: "bi-gear-fill",
    title: "Settings",
    body: "Add media folders, connect TMDb for posters, set up subtitles, and back up your server.",
  },
  {
    target: "#tabBtn-metrics",
    icon: "bi-speedometer2",
    title: "Metrics",
    body: "See how hard this computer is working and how much you're streaming.",
  },
  {
    target: "#tabBtn-notifications",
    icon: "bi-bell-fill",
    title: "Notifications",
    body: "Problems from this server and your devices show up here, with a red count when there's something new.",
  },
  {
    target: "#tabBtn-ai",
    icon: "bi-stars",
    title: "AI tools",
    body: "Optional helpers that can fix unrecognised titles and tidy your folders. Nothing changes without your OK.",
  },
  {
    target: "#tabBtn-about",
    icon: "bi-info-circle-fill",
    title: "You're all set",
    body: "You can take this tour again any time from the About page.",
  },
];

let tourIndex = -1;
let tourReturnFocus = null;

function tourIsOpen() {
  return tourIndex >= 0;
}

/** Shown automatically once per install; see the comment at the top. */
async function maybeStartFirstRunTour() {
  let settings;
  try {
    settings = await invoke("get_settings");
  } catch (_) {
    // Best effort: without settings we can't tell whether it was seen, and a
    // missed tour is better than one that keeps reappearing.
    return;
  }
  if (settings.tour_seen || tourIsOpen()) return;
  // Something else already covers the dashboard (a move, sign-in, setup).
  if (document.getElementById("dashView").classList.contains("d-none")) return;
  startTour();
  try {
    await invoke("mark_tour_seen");
  } catch (err) {
    showToast(String(err), "error");
  }
}

function startTour() {
  tourReturnFocus = document.activeElement;
  // A collapsed sidebar still shows every tab's icon, so each step's target
  // is always on screen; nothing needs expanding first.
  document.getElementById("tourBackdrop").classList.remove("d-none");
  document.body.classList.add("tour-open");
  showTourStep(0);
}

function closeTour() {
  if (!tourIsOpen()) return;
  tourIndex = -1;
  document.getElementById("tourBackdrop").classList.add("d-none");
  document.body.classList.remove("tour-open");
  if (tourReturnFocus && tourReturnFocus.isConnected && typeof tourReturnFocus.focus === "function") {
    tourReturnFocus.focus();
  }
  tourReturnFocus = null;
}

function showTourStep(index) {
  tourIndex = Math.max(0, Math.min(index, TOUR_STEPS.length - 1));
  const step = TOUR_STEPS[tourIndex];
  const last = tourIndex === TOUR_STEPS.length - 1;
  document.getElementById("tourIcon").className = `bi ${step.icon}`;
  document.getElementById("tourTitle").textContent = step.title;
  document.getElementById("tourBody").textContent = step.body;
  document.getElementById("tourProgress").textContent = `${tourIndex + 1} of ${TOUR_STEPS.length}`;
  document.getElementById("tourBackBtn").classList.toggle("d-none", tourIndex === 0);
  const next = document.getElementById("tourNextBtn");
  next.textContent = last ? "Done" : tourIndex === 0 ? "Start" : "Next";
  document.getElementById("tourSkipBtn").classList.toggle("d-none", last);
  positionTourStep();
  next.focus();
}

function positionTourStep() {
  if (!tourIsOpen()) return;
  const step = TOUR_STEPS[tourIndex];
  const card = document.getElementById("tourCard");
  const spotlight = document.getElementById("tourSpotlight");
  const target = step.target ? document.querySelector(step.target) : null;
  const rect = target?.getBoundingClientRect();
  const visible = rect && (rect.width > 0 || rect.height > 0);
  card.classList.toggle("tour-card-centered", !visible);
  // The ring's own shadow dims the page around it; with no ring, the
  // backdrop dims it instead.
  document.getElementById("tourBackdrop").classList.toggle("tour-backdrop-dim", !visible);
  spotlight.classList.toggle("d-none", !visible);
  if (!visible) {
    card.style.removeProperty("left");
    card.style.removeProperty("top");
    return;
  }
  const pad = 6;
  spotlight.style.left = `${rect.left - pad}px`;
  spotlight.style.top = `${rect.top - pad}px`;
  spotlight.style.width = `${rect.width + pad * 2}px`;
  spotlight.style.height = `${rect.height + pad * 2}px`;
  // Sit beside the highlighted item, kept fully inside the window.
  const margin = 16;
  const cardWidth = card.offsetWidth || 320;
  const cardHeight = card.offsetHeight || 180;
  let left = rect.right + margin + pad;
  if (left + cardWidth > window.innerWidth - margin) left = Math.max(margin, rect.left - cardWidth - margin);
  const top = Math.min(Math.max(margin, rect.top + rect.height / 2 - cardHeight / 2), Math.max(margin, window.innerHeight - cardHeight - margin));
  card.style.left = `${left}px`;
  card.style.top = `${top}px`;
}

function nextTourStep() {
  if (tourIndex >= TOUR_STEPS.length - 1) closeTour();
  else showTourStep(tourIndex + 1);
}

function previousTourStep() {
  if (tourIndex > 0) showTourStep(tourIndex - 1);
}

document.getElementById("tourNextBtn").addEventListener("click", nextTourStep);
document.getElementById("tourBackBtn").addEventListener("click", previousTourStep);
document.getElementById("tourSkipBtn").addEventListener("click", closeTour);
document.getElementById("tourCloseBtn").addEventListener("click", closeTour);
document.getElementById("takeTourBtn").addEventListener("click", startTour);
window.addEventListener("resize", positionTourStep);

// Capture phase, so the tour's keys win over the page's own shortcuts while
// it is open (the info modal's Escape handler, for one).
document.addEventListener("keydown", event => {
  if (!tourIsOpen()) return;
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    closeTour();
    return;
  }
  if (event.key === "ArrowRight") { event.preventDefault(); nextTourStep(); return; }
  if (event.key === "ArrowLeft") { event.preventDefault(); previousTourStep(); return; }
  if (event.key === "Tab") {
    const focusable = [...document.querySelectorAll("#tourCard button")].filter(button => !button.classList.contains("d-none"));
    if (!focusable.length) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const inside = document.getElementById("tourCard").contains(document.activeElement);
    if (event.shiftKey && (document.activeElement === first || !inside)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (document.activeElement === last || !inside)) {
      event.preventDefault();
      first.focus();
    }
  }
}, true);
