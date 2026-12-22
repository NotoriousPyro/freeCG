from django.urls import path
from shop.views import PostList, archive

urlpatterns = [
    path("posts/", PostList.as_view()),
    path("archive/", archive),
]
