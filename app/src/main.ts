import { mount } from "svelte";
import App from "./App.svelte";
import Hud from "./lib/Hud.svelte";
import "./app.css";

mount(location.hash === "#hud" ? Hud : App, { target: document.getElementById("app")! });
