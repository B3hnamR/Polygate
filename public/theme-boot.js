// Runs before the page paints (index.html loads it first), so the chosen theme, mode, font and text size are in place from the
// first frame instead of flashing the default. Kept in step with src/appearance.ts, which takes over once the app runs.
(function () {
  var root = document.documentElement;
  var read = function (key) { try { return localStorage.getItem(key) || ''; } catch (e) { return ''; } };
  var dark = false;
  try { dark = matchMedia('(prefers-color-scheme: dark)').matches; } catch (e) { /* no media queries: light */ }
  var mode = read('polygate-mode');
  root.setAttribute('data-mode', mode === 'light' || mode === 'dark' ? mode : dark ? 'dark' : 'light');
  var set = function (attribute, value, standard) {
    if (value && value !== standard && /^[a-z-]{1,24}$/.test(value)) root.setAttribute(attribute, value);
  };
  set('data-theme', read('polygate-theme') || 'mono', 'sea');
  set('data-font', read('polygate-font') || 'inter', 'barlow');
  set('data-text', read('polygate-text'), 'default');
})();
