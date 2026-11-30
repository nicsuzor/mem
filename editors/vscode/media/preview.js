/* Mem PKB Markdown Preview Script
 * Enhances .mem-pkb-ref-wrapper elements in VS Code Markdown Preview windows with
 * hover grace delay, focusout tracking, and viewport-aware positioning for .mem-pkb-hover-card.
 */
(function () {
  var CLOSE_GRACE_MS = 140;
  var closeTimers = typeof WeakMap !== 'undefined' ? new WeakMap() : null;

  function clearCloseTimer(el) {
    if (!el || !closeTimers) return;
    var timer = closeTimers.get(el);
    if (timer) {
      clearTimeout(timer);
      closeTimers.delete(el);
    }
  }

  function scheduleClose(el) {
    if (!el) return;
    clearCloseTimer(el);
    if (!closeTimers) {
      el.classList.remove('mem-pkb-hover-active');
      return;
    }
    var timer = setTimeout(function () {
      closeTimers.delete(el);
      el.classList.remove('mem-pkb-hover-active');
    }, CLOSE_GRACE_MS);
    closeTimers.set(el, timer);
  }

  function positionHoverCard(refEl) {
    if (!refEl) return;
    var card = refEl.querySelector('.mem-pkb-hover-card');
    if (!card) return;

    // Reset offsets and adaptive height before measuring
    card.style.left = '0px';
    card.style.right = 'auto';
    card.style.maxHeight = '';
    card.classList.remove('mem-pkb-flip-above');

    var rect = card.getBoundingClientRect();
    var refRect = refEl.getBoundingClientRect();
    var vw = window.innerWidth || document.documentElement.clientWidth || 800;
    var vh = window.innerHeight || document.documentElement.clientHeight || 600;

    // Clamp horizontally so the hover card stays inside [8, vw - 12]
    if (rect.right > vw - 12) {
      var shiftLeft = rect.right - (vw - 12);
      var newLeft = Math.max(-refRect.left + 8, -shiftLeft);
      card.style.left = newLeft + 'px';
      rect = card.getBoundingClientRect();
    }
    if (rect.left < 8) {
      var currentLeft = parseFloat(card.style.left || '0') || 0;
      card.style.left = currentLeft + (8 - rect.left) + 'px';
      rect = card.getBoundingClientRect();
    }

    // Flip above the reference link if the hover card would overflow the bottom of the viewport
    var spaceBelow = vh - refRect.bottom - 12;
    var spaceAbove = refRect.top - 12;
    if (rect.bottom > vh - 12) {
      if (spaceAbove >= rect.height + 4 || spaceAbove > spaceBelow) {
        card.classList.add('mem-pkb-flip-above');
        if (spaceAbove < rect.height + 4) {
          card.style.maxHeight = Math.max(120, Math.floor(spaceAbove - 4)) + 'px';
        }
      } else if (spaceBelow < rect.height + 4) {
        card.style.maxHeight = Math.max(120, Math.floor(spaceBelow - 4)) + 'px';
      }
    }
  }

  function bindPreviewListeners(root) {
    if (!root || !root.querySelectorAll) return;
    var refs = root.querySelectorAll('.mem-pkb-ref-wrapper, .mem-pkb-ref');
    for (var i = 0; i < refs.length; i++) {
      var ref = refs[i];
      if (ref.getAttribute('data-pkb-bound') === 'true') continue;
      ref.setAttribute('data-pkb-bound', 'true');

      ref.addEventListener('mouseenter', function (e) {
        var el = e.currentTarget;
        clearCloseTimer(el);
        el.classList.add('mem-pkb-hover-active');
        positionHoverCard(el);
      });

      ref.addEventListener('mouseleave', function (e) {
        var el = e.currentTarget;
        scheduleClose(el);
      });

      var card = ref.querySelector('.mem-pkb-hover-card');
      if (card) {
        card.addEventListener('mouseenter', (function (owner) {
          return function () {
            clearCloseTimer(owner);
            owner.classList.add('mem-pkb-hover-active');
          };
        })(ref));
      }

      ref.addEventListener('focusin', function (e) {
        var el = e.currentTarget;
        clearCloseTimer(el);
        el.classList.add('mem-pkb-hover-active');
        positionHoverCard(el);
      });

      ref.addEventListener('focusout', function (e) {
        var el = e.currentTarget;
        if (e.relatedTarget && el.contains(e.relatedTarget)) {
          return;
        }
        el.classList.remove('mem-pkb-hover-active');
      });

      ref.addEventListener('blur', function (e) {
        var el = e.currentTarget;
        if (e.relatedTarget && el.contains(e.relatedTarget)) {
          return;
        }
        el.classList.remove('mem-pkb-hover-active');
      });
    }
  }

  if (typeof document !== 'undefined') {
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', function () {
        bindPreviewListeners(document);
      });
    } else {
      bindPreviewListeners(document);
    }

    window.addEventListener('vscode.markdown.updateContent', function () {
      bindPreviewListeners(document);
    });

    if (typeof MutationObserver !== 'undefined' && document.body) {
      var observer = new MutationObserver(function () {
        bindPreviewListeners(document);
      });
      observer.observe(document.body, { childList: true, subtree: true });
    }
  }
})();
