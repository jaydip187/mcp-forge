// Each transcript has four shared stages and two alternative endings.
// Keep the full text readable without JavaScript and when printing.
function enhance(flow) {
  const steps = [...flow.querySelectorAll("li")];
  const player = document.createElement("div");
  player.className = "flow-player";
  player.innerHTML = `
    <div class="flow-top">
      <button type="button" class="flow-play"></button>
      <label>Outcome <select><option>Success</option><option>Failure</option></select></label>
    </div>
    <div class="flow-track" aria-label="Choose a stage"></div>
    <div class="flow-bottom">
      <button type="button" aria-label="Previous stage">←</button>
      <span aria-live="polite"></span>
      <button type="button" aria-label="Next stage">→</button>
    </div>`;
  const play = player.querySelector(".flow-play");
  const outcome = player.querySelector("select");
  const track = player.querySelector(".flow-track");
  const status = player.querySelector(".flow-bottom span");
  flow.querySelector("ol").setAttribute("aria-live", "polite");
  const [back, next] = player.querySelectorAll(".flow-bottom button");
  const buttons = steps.slice(0, 5).map((_, index) => {
    const button = document.createElement("button");
    button.type = "button";
    button.addEventListener("click", () => show(index));
    track.append(button);
    return button;
  });

  let current = 0;
  let timer;
  function show(index, playing = false) {
    clearTimeout(timer);
    current = index;
    const last = index === 4;
    const failed = outcome.selectedIndex === 1;
    const visible = last && failed ? 5 : index;
    steps.forEach((step, i) => step.classList.toggle("active", visible === i));
    flow.classList.toggle("denied", failed && last);
    buttons.forEach((button, i) => {
      const stage = steps[i === 4 && failed ? 5 : i];
      const title = stage.querySelector("strong").textContent;
      button.textContent = title;
      button.classList.toggle("passed", i < index);
      button.setAttribute("aria-current", i === index ? "step" : "false");
    });
    status.textContent = `Step ${index + 1} of 5 · ${buttons[index].textContent}`;
    back.disabled = index === 0;
    next.disabled = last;
    timer = playing && !last ? setTimeout(() => show(index + 1, true), 2400) : null;
    play.textContent = timer ? "Pause" : last ? "Replay" : current ? "Resume" : "Play";
  }
  play.onclick = () => show(current === 4 ? 0 : current, !timer);
  back.onclick = () => show(current - 1);
  next.onclick = () => show(current + 1);
  outcome.onchange = () => show(current, Boolean(timer));
  document.addEventListener("visibilitychange", () => {
    if (document.hidden && timer) show(current);
  });
  flow.prepend(player);
  player.insertBefore(flow.querySelector("ol"), player.lastElementChild);
  show(0);
}

document.querySelectorAll(".auth-flow").forEach(enhance);
