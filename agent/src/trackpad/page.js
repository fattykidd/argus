'use strict';

// How long a touch is still a tap, and when it turns into a right-click. In milliseconds.
const TAP = 250;
const HOLD = 550;
// After a tap, a finger that comes back this soon wants to drag, or to click twice.
const AGAIN = 220;
// A finger is never quite still. Up to this far, in pixels, it is.
const STILL = 10;
// With a second finger on it, the screen jumps between the two. No finger is this fast.
const JUMP = 90;
// How far a page scrolls for how far the finger goes. A higher number is faster.
const SCROLLING = 0.7;
// The PC lets go of a button if it hears nothing for 5 seconds.
const STILL_HERE = 2000;
const GIVE_UP = 3000;

const PROBLEMS = {
  401: 'Wrong token',
  403: 'Not allowed on the PC',
  409: 'Locked, or nobody is logged in',
  412: 'Only in allowed apps',
};

const find = id => document.getElementById(id);
const pad = find('pad');

// ---- To the PC -------------------------------------------------------------------------------

async function ask(path, body) {
  const request = {signal: AbortSignal.timeout(GIVE_UP)};
  if (body !== undefined) {
    request.method = 'POST';
    request.headers = {'Content-Type': 'application/json'};
    request.body = JSON.stringify(body);
  }
  const answer = await fetch(path, request);
  if (!answer.ok)
    throw new Error(PROBLEMS[answer.status] ?? 'The PC has a problem');
  return answer.json();
}

let steps = [];
let isSending = false;

// Moves add up while the PC is still busy with the ones before. So however slow the network is,
// the mouse never lags further behind than one answer.
function add(step) {
  const last = steps.at(-1);
  const kind = step.move ? 'move' : 'scroll';
  if (step[kind] && last?.[kind])
    last[kind] = [last[kind][0] + step[kind][0], last[kind][1] + step[kind][1]];
  else
    steps.push(step);
  send();
}

async function send() {
  if (isSending)
    return;
  isSending = true;
  while (steps.length > 0) {
    const now = steps.splice(0, 50);
    try {
      await ask('/v1/desktop/mouse', now);
      say('');
      if (now.includes('release'))
        setTimeout(showFront, 400);
    } catch (error) {
      // What is waiting was meant for a moment that has passed, except letting go.
      steps = steps.includes('release') ? ['release'] : [];
      say(explain(error));
    }
  }
  isSending = false;
}

function explain(error) {
  return error.name === 'TimeoutError' || error instanceof TypeError ? 'No answer' : error.message;
}

// ---- The line at the top ---------------------------------------------------------------------

let front = '';
let problemUntil = 0;

function say(problem) {
  const status = find('status');
  if (problem)
    problemUntil = Date.now() + 2000;
  else if (Date.now() < problemUntil)
    return;
  status.textContent = problem || front;
  status.classList.toggle('problem', Boolean(problem));
}

async function showFront() {
  try {
    const desktop = await ask('/v1/apps');
    front = desktop.apps.find(app => app.id === desktop.front)?.name ?? '';
    say(desktop.is_ready ? '' : PROBLEMS[409]);
  } catch (error) {
    say(explain(error));
  }
}

// ---- Fingers ---------------------------------------------------------------------------------

// Follow one finger on an element. The Remote's screen only reports one.
function follow(element, {down, move, up}) {
  let finger = null;
  let at = null;
  element.addEventListener('pointerdown', event => {
    if (finger !== null)
      return;
    finger = event.pointerId;
    at = event;
    element.setPointerCapture(finger);
    element.classList.add('touched');
    down?.();
  });
  element.addEventListener('pointermove', event => {
    if (event.pointerId !== finger)
      return;
    const [x, y] = [event.clientX - at.clientX, event.clientY - at.clientY];
    const time = Math.max(event.timeStamp - at.timeStamp, 1);
    at = event;
    if ((x !== 0 || y !== 0) && Math.hypot(x, y) < JUMP)
      move?.(x, y, time);
  });
  const end = event => {
    if (event.pointerId !== finger)
      return;
    finger = null;
    element.classList.remove('touched');
    up?.(event.type === 'pointercancel');
  };
  element.addEventListener('pointerup', end);
  element.addEventListener('pointercancel', end);
}

// A slow finger aims, a fast one crosses the screen.
function speedUp(x, y, time) {
  const speed = Math.hypot(x, y) / time;
  const factor = Math.min(0.9 + speed * 2.2, 4);
  return [x * factor, y * factor];
}

// The left button as it is on the PC. As on a laptop, a tap presses it at once and lets go a
// moment later, unless the finger comes back to drag.
const button = {
  isDown: false,
  letGoLater: 0,
  press() {
    this.isDown = true;
    add({press: 'left'});
  },
  release() {
    clearTimeout(this.letGoLater);
    this.letGoLater = 0;
    if (!this.isDown)
      return;
    this.isDown = false;
    add('release');
  },
};

const touch = {startedAt: 0, x: 0, y: 0, isMoving: false, wasHeld: false, hold: 0};

function startDragging() {
  pad.classList.add('dragging');
}

follow(pad, {
  down() {
    clearTimeout(button.letGoLater);
    Object.assign(touch, {startedAt: Date.now(), x: 0, y: 0, isMoving: false, wasHeld: false});
    touch.hold = setTimeout(() => {
      touch.wasHeld = true;
      if (button.isDown)
        startDragging();
      else
        click('right');
    }, HOLD);
  },
  move(x, y, time) {
    touch.x += x;
    touch.y += y;
    if (!touch.isMoving) {
      if (Math.hypot(touch.x, touch.y) < STILL)
        return;
      // From where it started, so that aiming at something small doesn't lose the first bit.
      [x, y] = [touch.x, touch.y];
      touch.isMoving = true;
      clearTimeout(touch.hold);
    }
    if (button.isDown)
      startDragging();
    add({move: speedUp(x, y, time)});
  },
  up(wasLost) {
    clearTimeout(touch.hold);
    pad.classList.remove('dragging');
    const isTap = !touch.isMoving && !touch.wasHeld && !wasLost && Date.now() - touch.startedAt < TAP;
    // This ends a drag, or the first click of two.
    button.release();
    if (isTap) {
      button.press();
      button.letGoLater = setTimeout(() => button.release(), AGAIN);
    }
  },
});

let hasScrolled = false;
follow(find('strip'), {
  down() {
    hasScrolled = false;
  },
  move(x, y) {
    hasScrolled = true;
    add({scroll: [0, y * SCROLLING]});
  },
  up() {
    if (hasScrolled)
      add('scroll-end');
  },
});

function click(which) {
  button.release();
  add({press: which});
  add('release');
}

follow(find('left'), {down: () => click('left')});
follow(find('right'), {down: () => click('right')});

setInterval(() => {
  if (button.isDown && steps.length === 0)
    add({move: [0, 0]});
}, STILL_HERE);

// ---- The Remote's own buttons ----------------------------------------------------------------

const KEYS = {
  ArrowUp: 'keys/up',
  ArrowDown: 'keys/down',
  ArrowLeft: 'keys/left',
  ArrowRight: 'keys/right',
  Enter: 'keys/enter',
  ChannelUp: 'windows/next',
  ChannelDown: 'windows/previous',
};

async function press(path) {
  try {
    await ask(`/v1/desktop/${path}`, {});
    showFront();
  } catch (error) {
    say(explain(error));
  }
}

// Back does on a long press what it does on the other screens: Escape.
let backHeld = 0;

addEventListener('keydown', event => {
  const isBack = event.key === 'Escape';
  if (!isBack && !Object.hasOwn(KEYS, event.key))
    return;
  event.preventDefault();
  if (!isBack) {
    press(KEYS[event.key]);
  } else if (!event.repeat && !backHeld) {
    backHeld = setTimeout(() => {
      backHeld = 0;
      press('keys/escape');
    }, HOLD);
  }
});

addEventListener('keyup', event => {
  if (event.key !== 'Escape' || !backHeld)
    return;
  clearTimeout(backHeld);
  backHeld = 0;
  press('keys/back');
});

// ---- Start -----------------------------------------------------------------------------------

document.addEventListener('visibilitychange', () => {
  if (document.hidden)
    button.release();
  else
    showFront();
});
document.addEventListener('contextmenu', event => event.preventDefault());

find('name').textContent = new URLSearchParams(location.search).get('name') ?? 'Trackpad';
showFront();
