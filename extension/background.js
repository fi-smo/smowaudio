// Asks Smowaudio how late the sound is right now. Only the extension can: Smowaudio turns web
// pages away, and a page's own request would be blocked as cross-origin anyway.
const URL = "http://127.0.0.1:47811/av-delay";

async function askSmowaudio() {
  try {
    const response = await fetch(URL, { cache: "no-store", signal: AbortSignal.timeout(1500) });
    if (!response.ok) return { error: `Smowaudio answered ${response.status}` };
    return await response.json();
  } catch {
    return { error: "Smowaudio isn't running, or video sync is off in it" };
  }
}

chrome.runtime.onMessage.addListener((message, _sender, reply) => {
  if (message !== "delay") return;
  askSmowaudio().then(reply);
  return true; // The reply comes later.
});
