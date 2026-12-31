import { createRoot } from 'react-dom/client';
import { App } from './app';
import './style.css';

// A browser that translates the page moves its text into other elements.
// React would fall over a piece that is not where it was left.
const { insertBefore, removeChild } = Node.prototype;
Node.prototype.removeChild = function <T extends Node>(node: T): T {
  return node.parentNode === this ? (removeChild.call(this, node) as T) : node;
};
Node.prototype.insertBefore = function <T extends Node>(node: T, next: Node | null): T {
  return insertBefore.call(this, node, next?.parentNode === this ? next : null) as T;
};

createRoot(document.getElementById('app')!).render(<App />);
