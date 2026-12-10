// Delays startup so a test can interrupt an activation while it is in maintenance.
const until = Date.now() + 8000;
while (Date.now() < until) {}
