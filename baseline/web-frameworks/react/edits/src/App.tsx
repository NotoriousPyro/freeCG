import React from 'react';
import { Route, Routes } from 'react-router-dom';
import { Home } from './views/About';

export function App() {
  return (
    <Routes>
      <Route path="/start" element={<Home />} />
    </Routes>
  );
}
