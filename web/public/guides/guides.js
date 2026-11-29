// Guides: the theme switch and copy buttons, as on the home page.
document.querySelectorAll("[data-copy]").forEach(function (btn) {
  btn.addEventListener("click", function () {
    var text = document.getElementById(btn.getAttribute("data-copy")).textContent;
    navigator.clipboard.writeText(text).then(function () {
      btn.textContent = "Copied";
      setTimeout(function () { btn.textContent = "Copy"; }, 1600);
    }, function () {
      btn.textContent = "Select and copy";
    });
  });
});
var themeButton = document.getElementById("theme");
if (themeButton) {
  themeButton.addEventListener("click", function () {
    var root = document.documentElement;
    var next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
    root.setAttribute("data-theme", next);
    try { localStorage.setItem("opskills-theme", next); } catch (e) {}
  });
}

// The list of guides: a button opens it on small screens, the box filters it, and "/"
// goes to the box.
var side = document.getElementById("side");
var sideToggle = document.querySelector(".side-toggle");
if (side && sideToggle) {
  sideToggle.addEventListener("click", function () {
    var open = side.classList.toggle("open");
    sideToggle.setAttribute("aria-expanded", open ? "true" : "false");
  });
}
var guideFilter = document.getElementById("guide-filter");
if (side && guideFilter) {
  var sideGroups = Array.prototype.slice.call(side.querySelectorAll(".side-group"));
  sideGroups.forEach(function (g) { g.setAttribute("data-open", g.open ? "1" : ""); });
  var sideEmpty = side.querySelector(".side-empty");
  guideFilter.addEventListener("input", function () {
    var q = guideFilter.value.trim().toLowerCase();
    var any = false;
    sideGroups.forEach(function (g) {
      var inGroup = g.querySelector("summary").textContent.toLowerCase().indexOf(q) !== -1;
      var hits = 0;
      Array.prototype.forEach.call(g.querySelectorAll("li"), function (li) {
        var on = !q || inGroup || li.textContent.toLowerCase().indexOf(q) !== -1;
        li.hidden = !on;
        if (on) hits++;
      });
      g.hidden = hits === 0;
      g.open = q ? hits > 0 : g.getAttribute("data-open") === "1";
      any = any || hits > 0;
    });
    sideEmpty.hidden = any;
  });
  document.addEventListener("keydown", function (e) {
    if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey) return;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName)) return;
    e.preventDefault();
    if (getComputedStyle(side).display === "none" && sideToggle) sideToggle.click();
    guideFilter.focus();
  });
  // Keep the page you're on in view in a long list.
  var here = side.querySelector(".side-group a[aria-current]");
  if (here && side.scrollHeight > side.clientHeight) side.scrollTop = Math.max(0, here.offsetTop - side.clientHeight / 2);
}

// On this page: mark the step being read.
var tocLinks = Array.prototype.slice.call(document.querySelectorAll('.guide aside a[href^="#"]'));
if (tocLinks.length && "IntersectionObserver" in window) {
  var seen = {};
  var spy = new IntersectionObserver(function (entries) {
    entries.forEach(function (en) { seen[en.target.id] = en.isIntersecting; });
    var current = tocLinks.filter(function (a) { return seen[a.getAttribute("href").slice(1)]; })[0];
    if (!current) return;
    tocLinks.forEach(function (a) { if (a === current) a.setAttribute("aria-current", "true"); else a.removeAttribute("aria-current"); });
  }, { rootMargin: "-90px 0px -55% 0px" });
  tocLinks.forEach(function (a) { var el = document.getElementById(a.getAttribute("href").slice(1)); if (el) spy.observe(el); });
}
