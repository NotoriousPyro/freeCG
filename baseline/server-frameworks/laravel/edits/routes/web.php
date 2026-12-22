<?php

use App\Http\Controllers\ReportController;
use Illuminate\Support\Facades\Route;

Route::put('/reports/{id}', [ReportController::class, 'index']);
