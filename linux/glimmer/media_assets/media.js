const query = document.querySelector("#query");
const results = document.querySelector("#results");
const notice = document.querySelector("#notice");
const viewTitle = document.querySelector("#view-title");
const searchLabel = document.querySelector("#search-label");
const count = document.querySelector("#result-count");
const template = document.querySelector("#media-title");
const viewButtons = [...document.querySelectorAll("[data-view]")];
const kindButtons = [...document.querySelectorAll("[data-kind]")];
let view = "discover";
let kind = "all";
let latestSearch;

function select(buttons, field, value) {
  for (const button of buttons) {
    button.setAttribute("aria-pressed", String(button.dataset[field] === value));
  }
}

function play(title, art, button) {
  const player = document.createElement(title.kind === "music" ? "audio" : "video");
  player.controls = true;
  player.preload = "metadata";
  player.setAttribute("playsinline", "");
  player.setAttribute("aria-label", title.title);
  player.src = "/play/" + encodeURIComponent(title.id);
  player.addEventListener("error", () => { notice.textContent = "Playback couldn’t start. Try Play again."; });
  art.replaceChildren(player);
  const syncControl = () => {
    button.textContent = player.ended ? "Replay" : player.paused ? "Resume" : "Pause";
  };
  for (const event of ["play", "pause", "ended"]) player.addEventListener(event, syncControl);
  button.onclick = () => {
    if (player.paused) player.play().catch(syncControl);
    else player.pause();
  };
  player.play().catch(syncControl);
}

function card(title) {
  const fragment = template.content.cloneNode(true);
  fragment.querySelector("h2").textContent = title.title;
  fragment.querySelector(".meta").textContent = title.label;
  fragment.querySelector(".description").textContent = title.description;
  fragment.querySelector(".source").textContent = title.credit;
  fragment.querySelector(".source").href = title.source;
  const license = fragment.querySelector(".license");
  license.href = title.license;
  license.textContent = title.licenseName;
  const art = fragment.querySelector(".art");
  if (title.poster) {
    const poster = new Image();
    poster.src = title.poster;
    poster.alt = "";
    art.append(poster);
  }
  const button = fragment.querySelector("button");
  const availability = fragment.querySelector(".availability");

  function ready() {
    button.textContent = "Play";
    availability.textContent = "In Library";
    button.removeAttribute("aria-disabled");
    button.onclick = () => play(title, art, button);
  }

  if (title.available) {
    ready();
  } else {
    button.textContent = "Request";
    button.onclick = async () => {
      if (button.getAttribute("aria-disabled") === "true") return;
      button.setAttribute("aria-disabled", "true");
      button.textContent = "Requesting…";
      notice.textContent = "";
      try {
        const response = await fetch("/api/request/" + encodeURIComponent(title.id), {method: "POST"});
        const data = await response.json();
        if (!response.ok) throw new Error(data.error);
        ready();
        notice.textContent = data.reused
          ? title.title + " is already in your library."
          : title.title + " was added to your library.";
      } catch {
        button.removeAttribute("aria-disabled");
        button.textContent = "Request";
        notice.textContent = "This title is unavailable right now. Try again later.";
      }
    };
  }

  return fragment;
}

async function refresh() {
  latestSearch?.abort();
  const request = new AbortController();
  latestSearch = request;
  results.setAttribute("aria-busy", "true");
  try {
    const response = await fetch("/api/catalog?q=" + encodeURIComponent(query.value), {signal: request.signal});
    if (!response.ok) throw new Error("Catalog unavailable");
    const catalog = await response.json();
    if (request.signal.aborted) return;
    const titles = catalog.filter(title => (kind === "all" || title.kind === kind) && (view !== "library" || title.available));
    titles.sort((first, second) => Number(second.available) - Number(first.available));
    results.replaceChildren(...titles.map(card));
    count.textContent = titles.length + (titles.length === 1 ? " title" : " titles");
    if (!titles.length) {
      const empty = document.createElement("p");
      empty.className = "empty";
      const label = {all: "titles", movie: "movies", tv: "TV shows", music: "music"}[kind];
      if (query.value.trim()) {
        empty.textContent = kind === "music" ? "No music matches this search." : "No " + label + " match this search.";
      } else if (view === "library") {
        empty.textContent = "Your library has no " + label + " yet.";
      } else {
        empty.textContent = kind === "music" ? "No music is available here yet." : "No " + label + " are available here yet.";
      }
      results.append(empty);
    }
  } catch {
    if (!request.signal.aborted) notice.textContent = "Couldn’t load the catalog. Reload this page to try again.";
  } finally {
    if (!request.signal.aborted) results.setAttribute("aria-busy", "false");
  }
}

query.form.addEventListener("submit", event => {
  event.preventDefault();
  refresh();
});
query.addEventListener("input", () => {
  notice.textContent = "";
  refresh();
});
for (const button of viewButtons) {
  button.onclick = () => {
    view = button.dataset.view;
    viewTitle.textContent = view === "library" ? "Library" : "Media";
    searchLabel.textContent = view === "library" ? "Search your library" : "Search movies, TV and music";
    select(viewButtons, "view", view);
    notice.textContent = "";
    refresh();
  };
}
for (const button of kindButtons) {
  button.onclick = () => {
    kind = button.dataset.kind;
    select(kindButtons, "kind", kind);
    notice.textContent = "";
    refresh();
  };
}
refresh();
