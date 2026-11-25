(() => {
  const panel = document.getElementById('account-status-panel');

  // The application's document-level Escape shortcut also hides the main window.
  window.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || !panel.matches(':popover-open')) return;
    event.preventDefault();
    event.stopPropagation();
    panel.hidePopover();
  }, true);

  // Close before window actions open a prompt underneath the popover's top layer.
  panel.addEventListener('click', event => {
    if (event.target.closest('.cpt-actions button')) panel.hidePopover();
  }, true);
})();
