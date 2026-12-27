// Runs before first paint so the page never flashes in the wrong look. See src/lib/look.ts.
(function () {
  var root = document.documentElement;
  var style = localStorage.getItem("style");
  var mode = localStorage.getItem("theme") || "dark";
  root.dataset.style = style === "focus" || style === "ledger" ? style : "modern";
  root.classList.toggle("dark", mode === "dark" || (mode === "system" && matchMedia("(prefers-color-scheme: dark)").matches));
})();
