const $ = (id) => document.getElementById(id);
const defaults = { enabled: true, trimMs: 0 };

const showTrim = (ms) => ($("trimText").value = `${ms > 0 ? "+" : ""}${ms} ms`);

async function refresh() {
  const answer = await chrome.runtime.sendMessage("delay");
  $("total").textContent = answer.error ? "No delay to match" : `${Math.round(answer.delay_ms)} ms`;
  const rows = answer.error ? [[answer.error, ""]] : answer.parts.map((p) => [p.name, `${Math.round(p.ms)} ms`]);
  $("parts").replaceChildren(
    ...rows.map((cells) => {
      const li = document.createElement("li");
      li.append(...cells.map((text) => Object.assign(document.createElement("span"), { textContent: text })));
      return li;
    }),
  );
}

chrome.storage.local.get(defaults).then(({ enabled, trimMs }) => {
  $("enabled").checked = enabled;
  $("trim").value = trimMs;
  showTrim(trimMs);
});
$("enabled").addEventListener("change", (e) => chrome.storage.local.set({ enabled: e.target.checked }));
$("trim").addEventListener("input", (e) => {
  showTrim(e.target.valueAsNumber);
  chrome.storage.local.set({ trimMs: e.target.valueAsNumber });
});
refresh();
setInterval(refresh, 1000);
