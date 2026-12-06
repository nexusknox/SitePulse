// Keeps a page's live section current without a full reload.
//
// The element marked data-refresh="SECONDS" is re-fetched from the same URL
// on that interval and its contents swapped in. Polling pauses while the tab
// is hidden and catches up as soon as it becomes visible again. Without
// JavaScript the page still works; it just updates on reload.
(function () {
  var root = document.querySelector("[data-refresh]");
  if (!root) return;
  var seconds = parseInt(root.getAttribute("data-refresh"), 10) || 15;
  var status = document.querySelector("[data-refresh-status]");
  var busy = false;

  function refresh() {
    if (busy || document.hidden) return;
    busy = true;
    fetch(window.location.href, { cache: "no-store", credentials: "same-origin" })
      .then(function (response) {
        if (!response.ok) throw new Error("HTTP " + response.status);
        return response.text();
      })
      .then(function (html) {
        var doc = new DOMParser().parseFromString(html, "text/html");
        var fresh = doc.querySelector("[data-refresh]");
        if (fresh) {
          // Keep expanded <details> sections (chart data, method note)
          // open across refreshes; matched by position in the section.
          var open = [];
          root.querySelectorAll("details").forEach(function (el, i) {
            if (el.open) open.push(i);
          });
          root.innerHTML = fresh.innerHTML;
          var details = root.querySelectorAll("details");
          open.forEach(function (i) {
            if (details[i]) details[i].open = true;
          });
        }
        if (status) status.textContent = "Updated " + new Date().toLocaleTimeString();
      })
      .catch(function () {
        if (status) status.textContent = "Could not refresh; retrying.";
      })
      .finally(function () {
        busy = false;
      });
  }

  setInterval(refresh, seconds * 1000);
  document.addEventListener("visibilitychange", function () {
    if (!document.hidden) refresh();
  });
})();
