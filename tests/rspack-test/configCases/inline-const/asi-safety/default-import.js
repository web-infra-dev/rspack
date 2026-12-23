"use client"
import { a } from "./a.mjs"
import lib from "./lib.cjs"
a.toString()

export function parenthesizedDefault() {
  let count = 0
  count++
  (lib.ok && count++)
  return count;
}
