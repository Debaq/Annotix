/**
 * ¿El evento de teclado debe ignorarse para los atajos globales?
 *
 * Cubre lo que antes se escapaba: `select`, comboboxes y, sobre todo, cualquier
 * elemento dentro de un diálogo Radix abierto (`role=dialog|alertdialog`). Con
 * el foco en un botón del diálogo, `g`, los dígitos o Supr seguían actuando
 * sobre la vista de detrás (borraban anotaciones seleccionadas).
 */
export function isTypingTarget(e: Event): boolean {
  const target = e.target;
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (target.isContentEditable) return true;
  if (target.getAttribute('role') === 'combobox') return true;
  return target.closest('[role="dialog"],[role="alertdialog"]') !== null;
}
