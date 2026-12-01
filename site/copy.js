const button = document.querySelector(".copy");
const command = document.querySelector("#cargo-command");
const status = document.querySelector(".copy-status");

if (navigator.clipboard?.writeText) {
  button.hidden = false;
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(command.textContent);
      status.textContent = "Command copied.";
    } catch {
      status.textContent = "Couldn’t copy automatically. Select and copy the command.";
    }
  });
}
