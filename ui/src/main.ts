import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';
import { setToken } from './lib/api/client';
import { extractToken } from './lib/api/token';

const token = extractToken();
setToken(token);

const target = document.getElementById('app');
if (target) mount(App, { target, props: { token } });
