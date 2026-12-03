// Ask for confirmation before submitting any form marked with data-confirm.
// Kept in a separate file (not an inline onsubmit) so a strict
// Content-Security-Policy can be added later without changes.
document.addEventListener("submit", function (event) {
  var message = event.target.getAttribute("data-confirm");
  if (message && !window.confirm(message)) {
    event.preventDefault();
  }
});
