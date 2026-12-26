
(function () {
  var tabs = Array.prototype.slice.call(document.querySelectorAll('.tab'));
  var frame = document.getElementById('pdf');
  function pick(i) {
    tabs.forEach(function (t) { t.setAttribute('aria-selected', String(t.dataset.s === String(i))); });
    Array.prototype.forEach.call(document.querySelectorAll('section.sheet'), function (s) {
      s.hidden = s.dataset.s !== String(i);
    });
    var tab = tabs.filter(function (t) { return t.dataset.s === String(i); })[0];
    if (frame) {
      var src = tab && tab.dataset.src;
      frame.hidden = !src;
      if (src && frame.getAttribute('src') !== src) frame.setAttribute('src', src);
    }
    if (tab) tab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    try { history.replaceState(null, '', '#s' + i); } catch (e) { /* 覚えられないだけ */ }
  }
  tabs.forEach(function (t) { t.addEventListener('click', function () { pick(t.dataset.s); }); });
  document.addEventListener('keydown', function (e) {
    if (e.key !== 'ArrowRight' && e.key !== 'ArrowLeft') return;
    var cur = tabs.findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
    var next = Math.max(0, Math.min(tabs.length - 1, cur + (e.key === 'ArrowRight' ? 1 : -1)));
    if (next !== cur) pick(tabs[next].dataset.s);
  });
  var m = /^#s(\d+)$/.exec(location.hash);
  pick(m && tabs.some(function (t) { return t.dataset.s === m[1]; }) ? m[1] : (tabs[0] ? tabs[0].dataset.s : 0));
})();
