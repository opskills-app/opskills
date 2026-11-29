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
