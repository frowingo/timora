document.querySelectorAll(".timora-toast").forEach((element) => {
  bootstrap.Toast.getOrCreateInstance(element).show();
});

document.querySelectorAll("form[data-confirm]").forEach((form) => {
  form.addEventListener("submit", (event) => {
    if (!window.confirm(form.dataset.confirm)) {
      event.preventDefault();
    }
  });
});

document.querySelectorAll("form[data-loading-form]").forEach((form) => {
  form.addEventListener("submit", () => {
    if (window.jQuery && !window.jQuery(form).valid()) {
      return;
    }

    const button = form.querySelector("button[type='submit']");
    if (!button) {
      return;
    }

    button.disabled = true;
    button.dataset.originalText = button.textContent;
    button.textContent = button.dataset.loadingText || "İşleniyor...";
    form.classList.add("is-loading");
  });
});

document.querySelectorAll("[data-progress-input]").forEach((input) => {
  const output = input.closest("div")?.querySelector("[data-progress-output]");
  input.addEventListener("input", () => {
    if (output) {
      output.textContent = `${input.value}%`;
    }
  });
});
